# Getting started

## Connect a database

The first time Sequelizer opens, it asks for a database.

1. Pick what it runs on.
2. For a server, paste its URL, or press **Fill it in** and type its host, user and password. For SQLite or DuckDB,
   choose the file.
3. Press **Connect**.

Nothing is saved until the database has answered. If it doesn't, Sequelizer says which step failed.
[Connecting](connecting.md) covers SSH, proxies, clouds and lakes.

⇧⌘H shows all your connections. Picking another one opens it in the same window, and each opens as you left it. For a
second window, press ⇧⌘N, or hold ⌘ as you pick.

## Find your way round

The strip on the left goes between the sections:

![Explorer, with a table open on its columns](../website/img/win-structure.webp)

| Section | Keys | What it is for |
|---|---|---|
| Explorer | ⌘1 | The database's tables, views, functions and the rest |
| Query | ⌘2 | Writing and running SQL |
| Converse | ⌘3 | Asking in your own words, once [AI is set up](ai.md) |
| Dashboards | ⌘4 | Questions side by side |
| Questions | ⌘5 | Answers worth keeping |
| Optimise | ⌘6 | What is slow, and what to do about it. On a DuckLake, this is **Lake** |
| Monitor | ⌘7 | What the server is doing now |

A section that a database can't have isn't shown. SQLite, for example, has no Monitor.

Three keys take you most places:

- **⌘O** goes to anything by name: a table, a column, a question, another connection.
- **⌘K** does anything by name, and finds statements you ran before.
- **⌘[** goes back to where you were.

## Try it out

1. In Explorer, press a table. It opens on **Structure**; **Data** has its rows. The next
   table opens on whichever of the two you pressed last.
2. Press ⌘T for a new query, write some SQL, and press ⌘↵ to run it.
3. Press **Chart** above the rows to see them drawn.
4. If the answer is worth keeping, press **Save**, then **Save as question**.

Light, dark or the system's look is in Settings (⌘,) › General.

## Keep it up to date

Pick **Sequelizer › Check for Updates…**. If a newer version is out, press **Update**: it is downloaded and checked to be
ours, and **Reopen now** goes to it. Or carry on: it is there the next time you open Sequelizer. Your connections, tabs
and saved work stay as they are.

Sequelizer never looks by itself unless you turn on **Look once a day**, in Settings › About.
