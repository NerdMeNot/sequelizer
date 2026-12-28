# Querying

⌘T opens a query tab.

![A query, with its rows and a chart](../website/img/win-query.webp)

## Running

| Keys | What they do |
|---|---|
| ⌘↵ | Run the statement the cursor is in |
| ⇧⌘↵ | Run every statement in the tab |
| ⌘. | Stop |
| ⌃Space | Show what could be typed here |

Press a column's heading to sort the rows. Large results are read a page at a time as you scroll, and are sorted by
ending the query with `ORDER BY`. **Count rows** says how many there are in all.

A statement is committed as it finishes, unless you began a transaction with `BEGIN`. While one is open the bar
above the rows says so, with **Commit** and **Roll back**. Closing the tab, the window or the app asks first.

## Rows, chart, plan

- **Chart** draws the rows. Sequelizer picks a kind that suits them, and you can pick another.
- **Explain** (⌘E) says how the server would run the statement, in plain words, and where the time would go.
  Press **Time it** (⇧⌘E) to have it really run and be measured. A change it makes is
  rolled back, unless you have a transaction open: then it is part of that.
- **Optimise** looks for an index or a rewrite that would make it faster, on PostgreSQL, MySQL and MariaDB.

![A plan, explained in plain words](../website/img/win-plan.webp)

## Keeping your SQL

- ⌘S keeps the tab, in the **Saved** list or in a `.sql` file. ⇧⌘S keeps it under another name.
- ⇧⌘O opens a `.sql` file. You can also drop one on the window.
- **Save as question** keeps the query with its chart and filters, ready for a dashboard. See
  [Questions and dashboards](questions-and-dashboards.md).
- **History** has the statements you ran, to search and use again. **Clear**, under it, deletes them.

A window opens with its tabs as you left them. Nothing in them is run again by itself.

## Exporting

**Export** writes every row of the result, not only those on the screen, as CSV, Excel or JSON. Excel holds just over
a million rows; use CSV beyond that.

## With AI on

⇧⌘I changes the statement in your own words, and shows the difference before you take it. **Fix it** appears when a
statement fails. A table's name typed wrong is offered right: **Change it to orders**, then run it again. **Ask about it** starts a conversation about the query. See [AI](ai.md).
