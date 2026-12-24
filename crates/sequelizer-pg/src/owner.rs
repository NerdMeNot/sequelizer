//! Whose an object is that a login may not touch: who to ask.

use tokio_postgres::types::Type;

use crate::{Error, Result, Server};

/// Who the session acts as, and whose the tables of a name are, if they
/// are all one login's.
const OWNER_OF: &str = "\
    SELECT current_user::text,
      (SELECT min(pg_catalog.pg_get_userbyid(c.relowner)::text)
       FROM pg_catalog.pg_class c
       WHERE c.relname = $1 AND c.relkind IN ('r', 'p', 'v', 'm', 'f', 'S')
       HAVING count(DISTINCT c.relowner) = 1)";

/// Who was refused a table, and who could do it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner {
    /// Who the session acts as: the login, unless it has set a role.
    pub acting: Box<str>,
    /// Whose the table is, when every one of its name has one owner.
    pub owner: Option<Box<str>>,
}

impl Server {
    /// Whose the table (or view, or sequence) named `name` is, and who this
    /// session acts as.
    pub async fn owner_of(&self, name: &str) -> Result<Owner> {
        self.guarded(async {
            let row = self
                .client
                .query_typed(OWNER_OF, &[(&name, Type::NAME)])
                .await?;
            let row = row
                .first()
                .ok_or_else(|| Error::Unexpected("no answer to who owns it".into()))?;
            Ok(Owner {
                acting: row.try_get(0)?,
                owner: row.try_get(1)?,
            })
        })
        .await
    }
}
