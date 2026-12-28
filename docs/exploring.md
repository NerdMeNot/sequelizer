# Exploring and editing

## A table's page

Press a table in Explorer to open it.

![A table’s Structure](../website/img/win-structure.webp)

Its tabs:

| Tab | What it shows |
|---|---|
| Structure | Each column, its type, its keys, and how much of it is empty |
| Data | The rows |
| Relations | The tables it points to, and those that point to it |
| Meaning | What the table and its columns stand for. See [Meaning](meaning.md) |
| Indexes | Its indexes, and how much each is used |
| Partitions | Where the table is split: what it is split by, and each partition with the rows it keeps, how many, and its size. In PostgreSQL, press one to open it as a table |
| DDL | The SQL that makes it |

**More** has a profile of its values, its grants, and its triggers and policies where there are some. A database
without one of these doesn't show the tab.

For the whole schema as a drawing, press ⌘K and pick **Diagram of the schema**. It exports as SVG or Mermaid.

![The demo shop’s schema as a diagram](../website/img/win-diagram.webp)

## Finding rows

On Data, press **Filter** and pick a column, then a test or one of its values. With AI on, you can also type what
you want, such as "unpaid, over 100, last month", and it becomes ordinary filters you can change.

- Press a column's heading to sort by it, again for the other way, and once more for how it was. The whole table is
  sorted, not only the rows on screen.
- Right-click a value for **Only** that value, or **All but** it. Right-click a heading to sort or filter by it, or to
  read what it means.
- **Space** peeks at a value: long text, JSON, or the row a key points to.
- **⌥Space** keeps it open beside the rows as you move.
- **⌘C** copies what is selected. ⇧⌘C includes the column names.

## Changing rows

![Two edits waiting in the grid, with Review and commit below](../website/img/win-data.webp)

1. Press ↵ on a cell, and type. ⌘⌫ marks a row for deletion.
2. Your changes wait, marked in the grid. Nothing has been written.
3. Press **Review & commit…** (⌘S) to read the SQL, then commit. On a protected environment you type the
   connection's name first.

If someone changed the row since you read it, your change isn't laid over theirs. To add a row, or export the
table, use the three dots above the rows.

Rows can be changed when the table has a key and your login may change it. The rows of a query can't be: open the
table.

## Importing a CSV

Use **Import…** in the same menu, or on an empty database's page. Match the file's columns to the table's, or make a
new table from them. Every row is tried on the server and taken back before you are offered the import, so you see
what would fail first.

## What changed

When a table or a column is added, changed or dropped, Explorer notices the next time it reads the database.
**What changed in the database**, in ⌘K, lists it.
