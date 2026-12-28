# Environments

The same database often exists more than once: local, staging, production. Add each as an environment of one
connection, and what you know about it (questions, dashboards, what columns mean) is shared between them.

- **Add environment**, on the connection's page, asks where the next one is. Only the connection has a name.
- The pencil beside that name changes it, for all its environments.
- **Move…** takes an environment to another connection, or makes it one of its own, if it was added to the wrong one.

## Moving between them

- The name in the title bar switches between them.
- ⌃⌘↓ takes the SQL you are writing to the next environment. It isn't run until you say so.
- **Compare with…** in ⌘K shows a table or a query here beside another environment.

## Protected ones

Settings › Environments names, colours and orders them, and says which are **Protected**. On a protected one,
changes to rows ask you to type a name first, and AI starts at suggesting only.

This is what a protected one asks before it changes any rows:

![Two changes to production, waiting for the connection’s name to be typed](../website/img/win-review.webp)
