# Meaning

Every database has a column whose codes only a few people understand. Meaning is where you say it once. After that:

- a short code in your results has its meaning beside it, such as `w` and *the website*;
- the editor says what each table holds as you type;
- Converse writes its queries knowing it.

## Writing it yourself

Open a table and its **Meaning** tab. Press a column's line to say what it means, what it points to, and whether it is
personal. This works with AI off.

![Saying what a column means](../website/img/win-means.webp)

Words your team uses, such as "active customer", can be added on the database's own page, with the SQL they stand for.

## Having it described

With [AI set up](ai.md), press **Describe the whole database** on the database's page. You choose which schemas, and
whether the model may see a few values or only names.

It works in the background, one model request or more a table, so on a large database look at the cost of the first
few. Where the AI may read, it checks what it writes against the data. At the end it asks only what the data couldn't
tell it.

Your words always win. The AI never writes over a line of yours, and a line of its own that would change waits for you to
keep it or leave it.

## Between environments

What you write holds for every environment of the database. Where one differs, say staging keeps amounts in euros and
production in cents, Sequelizer asks which is right there and keeps that for that environment alone.
