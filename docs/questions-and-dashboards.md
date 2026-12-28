# Questions and dashboards

A **question** is an answer worth keeping: a query with a name, a chart and filters. A **dashboard** is questions side
by side. Both belong to the database, so they are there on each of its environments. They are kept on this Mac, and
aren't shared with other people.

![A dashboard with four questions on it](../website/img/win-dash.webp)

## Making a question

In Questions (⌘5), press **New question**:

- **Pick a table:** choose what to show, how to narrow it and what to group by. No SQL needed.
- **Write SQL:** write `:name` where a filter should go, as in `where country = :country`.
- **Ask for it:** say it in words, with AI on.

You can also press **Save as question** on a query, a table's rows or an answer in Converse.

## Looking into an answer

![A question’s own page](../website/img/win-question.webp)

Press a bar, a point or a figure to see the rows behind it, split it another way, or keep only that part. What you
do there is for now: the question changes only when you say so.

**Why did it change?**, on a figure over time, sets one stretch beside the one before and shows where the difference
is. It is arithmetic and needs no AI. It says where a number changed, and can't know the cause.

If you know the cause, mark it: **Mark an event on the charts** in ⌘K puts a note on that day on every chart.

Each question keeps its earlier versions, and you can go back to one.

## Dashboards

In Dashboards (⌘4), press **New dashboard** for a blank one, a copy, or one made from a table.

- **Add** puts questions on it.
- **Edit** is for moving, resizing, and adding headings and pages.
- Filters at the top apply to every question that has that column.
- Pressing a bar works as it does on a question.

A dashboard is read when you open it and when you press Refresh. It can also refresh every so many minutes, while
you are looking at it, and fill the screen.
