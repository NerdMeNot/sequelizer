# Environments

The same database often exists more than once: local, staging, production. Add each as an environment of one
connection, and what you know about it (questions, dashboards, what columns mean) is shared between them.

- **Add environment**, on the connection's page, asks where the next one is. Only the connection has a name.
- The pencil beside that name changes it, for all its environments.
- **Move…** takes an environment to another connection, or makes it one of its own, if it was added to the wrong one.

## Moving between them

- The name in the title bar switches between them, in the same window. Your tabs and SQL are kept for when you come
  back. If a query is running or a transaction is open, Sequelizer asks first.
- To have two side by side, hold ⌘ as you pick one, or press **Open in a new window**.
- ⌃⌘↓ takes the SQL you are writing to the next environment. It isn't run until you say so.
- The title bar always says which one you are on. A protected one is filled with its colour.
- **Compare with…** in ⌘K shows a table or a query here beside another environment.
- **Compare environments**, in the title bar's menu, lists the tables that aren't the same everywhere: which
  environments lack one, and whose columns differ. It goes by what was last read on each.

## Protected ones

Settings › Environments names, colours and orders them, and says which are **Protected**. On a protected one,
changes to rows ask you to type a name first, and AI starts at suggesting only.

This is what a protected one asks before it changes any rows:

![Two changes to production, waiting for the connection’s name to be typed](../website/img/win-review.webp)
