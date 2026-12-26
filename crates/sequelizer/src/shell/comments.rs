//! What is known about a table, put in the database as its comments: the
//! SQL opens in Query and the person runs it, as nothing here writes to a
//! database by itself. A bar over the tab leads back to the table.

use gpui::{Context, Div, SharedString, Window};
use sequelizer_context::meaning::Comments;
use sequelizer_context::{Name, TableKind};
use sequelizer_engine::ObjectKind;

use super::kept::say;
use super::object::ObjectView;
use super::table::TableView;
use super::{Shell, Shown, came};
use crate::assets::Icon;
use crate::theme::Palette;

/// The SQL that writes `comments`, with who may run it said over it.
fn sql_of(name: &Name, sql: &str, roles: bool) -> String {
    format!(
        "-- What is known about {name}, as comments anyone can read in any tool.\n\
         {}{sql}",
        // Only where a table has an owner.
        if roles {
            "-- It needs the table\u{2019}s owner.\n"
        } else {
            ""
        }
    )
}

impl Shell {
    /// Opens the SQL that writes `comments` of table `name`, unrun.
    pub(super) fn open_comments(
        &mut self,
        name: Name,
        comments: &Comments,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can().dialect.is_mysql() {
            let sql = sequelizer_pg::ddl::comment_on(
                (&name.schema, &name.table),
                comments.kind,
                comments.table.as_deref(),
                &comments.columns,
            );
            return self.show_comments(name, &sql, window, cx);
        }
        // A column's comment is part of what it is there: the table is read
        // for what else each says.
        let Some(connection) = self.link.connection() else {
            return;
        };
        let reading = connection.table(&name.schema, &name.table);
        // Used once the table is read.
        let comments = comments.clone();
        cx.spawn_in(window, async move |shell, cx| {
            let read = reading.await;
            shell
                .update_in(cx, |shell, window, cx| match read {
                    Ok(Some(table)) => {
                        let sql = table.comment_on(comments.table.as_deref(), &comments.columns);
                        shell.show_comments(name, &sql, window, cx);
                    }
                    Ok(None) => say(
                        "Couldn’t write the comments",
                        &format!("{name} isn’t there any more."),
                        window,
                        cx,
                    ),
                    Err(error) => say(
                        "Couldn’t write the comments",
                        &error.to_string(),
                        window,
                        cx,
                    ),
                })
                // The window closed before the table was read.
                .ok();
        })
        .detach();
    }

    fn show_comments(
        &mut self,
        name: Name,
        sql: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_tab(&sql_of(&name, sql, self.can().roles), window, cx);
        if let Some(tab) = self.tabs.last_mut() {
            tab.title = Some(format!("Comments for {}", name.table).into());
            tab.comments = Some(name);
        }
        cx.notify();
    }

    /// The bar over such a tab.
    pub(super) fn comments_bar(&self, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let name = self.active_tab()?.comments.as_ref()?;
        let said = SharedString::from(format!("From {name}, Meaning."));
        // The press's own copy.
        let name = name.clone();
        let back = move |shell: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            shell.show_meaning_of(&name, window, cx);
        };
        Some(came::bar_back(Icon::Table, said, palette, cx, back))
    }

    /// Whether `name` is a table or a view, as the catalog was read last.
    pub(super) fn kind_of(&self, name: &Name, cx: &Context<Self>) -> ObjectKind {
        let catalog = self.explorer.read(cx).shared_catalog();
        match catalog.and_then(|catalog| Some(catalog.get(name)?.kind)) {
            Some(TableKind::View) => ObjectKind::View,
            Some(TableKind::Kept) => ObjectKind::MaterializedView,
            Some(TableKind::Table) | None => ObjectKind::Table,
        }
    }

    /// Table or view `name`, on its Meaning tab.
    pub(super) fn show_meaning_of(
        &mut self,
        name: &Name,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let kind = self.kind_of(name, cx);
        self.open_object(&name.schema, &name.table, kind, true, true, window, cx);
        let tab = self.active_tab().and_then(|tab| tab.object.as_ref());
        match tab.map(|object| &object.view) {
            Some(Shown::Table(view)) => view.update(cx, TableView::show_meaning),
            Some(Shown::Other(view)) => view.update(cx, ObjectView::show_meaning),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use sequelizer_context::TableKind;

    use super::*;

    #[test]
    fn the_sql_says_what_it_is_and_quotes_what_it_must() {
        let sql = sequelizer_pg::ddl::comment_on(
            ("sales", "refunds"),
            TableKind::Table,
            Some("One refund"),
            &[(
                "Who".into(),
                "The customer\u{2019}s o'clock [pii]".to_owned(),
            )],
        );
        let sql = sql_of(&Name::new("sales", "refunds"), &sql, true);
        assert!(sql.starts_with("-- What is known about sales.refunds"));
        assert!(sql.contains("COMMENT ON TABLE sales.refunds IS\n  'One refund';\n"));
        assert!(sql.ends_with(
            "COMMENT ON COLUMN sales.refunds.\"Who\" IS\n  'The customer\u{2019}s o''clock [pii]';\n"
        ));
    }
}
