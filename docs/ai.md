# AI

Sequelizer works without AI. Until you set one up nothing is sent to any model, and turning it off removes it from
every screen.

## Setting it up

Open Settings (⌘,) › General and add a provider:

- **With a key of yours:** Anthropic, OpenAI, Google Gemini, Azure OpenAI, Mistral, OpenRouter and others.
- **On your Mac:** Ollama or llama.cpp. Nothing leaves your Mac.
- **Another server:** LiteLLM, or anything that speaks OpenAI's API.

![Settings, with the providers to choose from](../website/img/win-provider.webp)

One tiny request checks that it works before anything is saved. You pay your provider directly. Answers show what
they cost where the price is known, and you can set a monthly limit.

A subscription such as Claude Pro or ChatGPT Plus can't be used: those don't come with a key for other apps.

## Asking

In **Converse** (⌘3), ask as you would ask a colleague: "Which countries brought in the most last month?"

![An answer in Converse, its query waiting to be run](../website/img/win-ask.webp)

1. It says how it read the question, and marks what it guessed. Press a guess to change it.
2. It shows the query it wrote.
3. The query runs, or waits for you to press **Run**, depending on what you allow.
4. Keep the answer as a question, open it in Query, or ask a follow-up.

A model can be wrong. Read the query before you rely on a number that matters.

## How far it may go

You choose for each connection, in Settings › General or above the question box:

| Setting | What it may do |
|---|---|
| Suggest only | Write SQL. Only you run it. Protected environments start here |
| Read | Run queries that only read, by itself or after asking you, whichever you choose |
| Draft writes | Also write changes to rows. Each one waits for your approval, showing about how many rows it changes |

You can also limit it to certain schemas or tables. It isn't told about the others, and a query that reaches one is
refused.

At no level does it change the schema, grants or settings, or run maintenance. It can write that SQL for you to run.

These limits don't rest on the model behaving. Its queries run in a read-only session, with a time limit and a row
limit, and each is checked before it runs. If the check isn't sure, the query is refused.

## What is sent

| | |
|---|---|
| Always, once you ask | Your question, the names and types of the tables involved, and what is known of them |
| Unless you turn it off | The SQL you are working on |
| Only if you allow it | Rows and common values from the tables. Protected environments start without |
| Never | Passwords and keys |

Mark a column **Personal** on its table's Meaning tab, and its values are left out or sent as `<redacted>`,
as you choose. A query that would work one into something else is refused.

Every statement the AI runs is recorded on this Mac, with who approved it.
