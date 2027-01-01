# AI

Sequelizer works without AI. Until you set one up nothing is sent to any model, and turning it off removes it from
every screen.

## Setting it up

Press **Set up AI** where a screen offers it, or open Settings (⌘,) › General and add a provider:

- **With a key of yours:** Anthropic, OpenAI, Google Gemini, Azure OpenAI, Mistral, OpenRouter and others.
- **Your company's cloud:** Amazon Bedrock, Google Vertex AI or Azure OpenAI. See below.
- **On your Mac:** Ollama, LM Studio or llama.cpp. No key, and nothing leaves your Mac. See below.
- **Another server:** LiteLLM, or anything that speaks OpenAI's API.

![Settings, with the providers to choose from](../website/img/win-provider.webp)

One tiny request checks that it works before anything is saved. You pay your provider directly. Answers show what
they cost where the price is known, and you can set a monthly limit.

A subscription such as Claude Pro or ChatGPT Plus can't be used here: those don't come with a key for other apps. If you
have Claude Code, Codex or Cursor on such a plan, let it [ask through Sequelizer](#other-ai-apps) instead.

### A model on your Mac

If Ollama or LM Studio is running, Sequelizer finds it and lists its models: press one and it is set up.

If you have neither, Ollama is the shorter way:

1. Install it from [ollama.com](https://ollama.com/download) and open it.
2. In Terminal, run `ollama pull qwen3.5:9b`. It is a 6.6 GB download, and suits a Mac with 16 GB of memory. With
   32 GB, `qwen3.5:27b` answers better.
3. In Sequelizer, press **Set up AI** › **Ollama**, then the model.

The model must be able to use tools: that is how it reads your tables. The check finds out before anything is saved.

- **LM Studio:** load the model with a context length of 16,000 or more, and start the server in its Developer section.
- **llama.cpp:** start it with `llama-server --jinja -c 16384 -m model.gguf`.
- **On another computer:** press **Use another address** and type where it answers.

A small model on your Mac is slower than a hosted one and gets more questions wrong. Read its queries with more care.

### Your company's cloud

If your company already pays for models in its own cloud account, use those. For Bedrock and Vertex AI there is no key to
paste: Sequelizer uses the sign-in that the cloud's own command line keeps on your Mac.

- **Amazon Bedrock:** type your AWS profile (leave it empty for the usual one) and the region. If the profile signs in
  through a browser, run `aws sso login` first. Your login needs `bedrock:InvokeModel` and
  `bedrock:InvokeModelWithResponseStream`.
- **Google Vertex AI:** run `gcloud auth login` in Terminal, then type the project's id. The location `global` has every
  model. Your login needs the role Vertex AI User, and a Claude model must first be turned on in Model Garden.
  Sequelizer offers Gemini and Claude there.
- **Azure OpenAI:** your resource's address, a key, and the name of the deployment.

Then pick a model. The list is every model known for that region, and your account may not have all of them: the check
says so if it doesn't.

## Asking

In **Converse** (⌘3), ask as you would ask a colleague: "Which countries brought in the most last month?"

![An answer in Converse, its query waiting to be run](../website/img/win-ask.webp)

1. It says how it read the question, and marks what it guessed. Press a guess to change it.
   If your data doesn't record what you asked, it says so, and asks which table or column holds it.
2. It shows the query it wrote.
3. The query runs, or waits for you to press **Run**, depending on what you allow.
4. Keep the answer as a question, open it in Query, or ask a follow-up.

Save the queries your team trusts under plain names, such as "Active accounts". When a question sounds like one,
the model is shown it and keeps its conditions, so "active" means what it means to you.

One quiet line over the answer says what it is doing, and how long it took. Press it to see each step, what the model
thought on the way, and what it cost.

### A cheaper model first

If your provider has a model that costs much less than the one you chose, turn on **Cheaper model first** in
**Settings › General**. The cheaper one then answers, and yours takes over when that one isn't sure.

- **How it knows:** where reads run without asking, the cheaper model answers twice, side by side, and Sequelizer
  compares the rows. If they differ, if the server keeps refusing its queries, or if the query turns out not to answer
  your question, your model starts again from the beginning. Where each query waits for **Run** it is asked once, so
  fewer mistakes are caught.
- **What you see:** "Haiku wasn't sure. Asking Sonnet…" while it happens. The steps say why, and what each model cost.
  Your model then answers the rest of that conversation.
- **If you doubt an answer:** press **Ask Sonnet** beside it. Both answers are kept.
- **To change who answers:** press the model's name under the question box. You can have both in turn, or always one.

In our tests with Claude Haiku 5.5 and Sonnet 5.5, a question cost less than half as much as with Sonnet alone. There is
a price for that:

- **It is slower.** An answer usually took 9 to 15 seconds, where Sonnet alone took 7 to 10.
- **Moving up costs more.** About one question in five went on to Sonnet. Those took about 25 seconds on our hardest
  questions, and cost more than asking Sonnet directly.
- **It can still be wrong.** Two tries can make the same mistake. For the fewest mistakes, keep it off.

### Charts

The answer is drawn as the chart that suits it: bars, lines, stacked columns, a heatmap, a scatter and the rest that
[questions](questions-and-dashboards.md) have. Ask for one by name ("as a heatmap"), or press the chart's name over the
answer to draw it another way.

### Coming back to a conversation

Every conversation is kept on this Mac, with the rows and the chart of its answers. An answer an hour old or more says
so. After a day its chart is paler, and after a week it carries a warning. **Refresh** reads its rows again, as you and
without asking a model. If they differ from what the words above say, the answer tells you.

Deleting a conversation deletes its rows too.

A model can be wrong. Read the query before you rely on a number that matters.

### When an answer goes wrong

**Help › Copy Conversation for Debugging…** puts the conversation into text you can paste into a bug report or a coding
assistant: what you asked, each step and how long it took, the query, and what the model was sent and said. It is also in
⌘K, and at the foot of an answer's opened steps.

You see the text before you copy it, and nothing is sent anywhere. It never holds a password, a key, a host or a login.
**Without values**, which it starts with, text in quotes, numbers and the rows are taken out. Names of tables and
columns stay, and so do your questions and the model's words, so read it before you share it. **With values** leaves
everything in.

Copy it before you close the conversation: what the model was sent is kept only while it is open.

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

## Other AI apps

Claude Code, Codex, Cursor and other apps that speak MCP can ask your databases through Sequelizer, on the plan you
already have with them. They use the connections saved here and never get a password.

1. Open Settings (⌘,) › General › **Other AI apps** and turn it on.
2. Pick your app, press **Copy**, and paste the command in Terminal. For Cursor, put the text in the file
   `.cursor/mcp.json` in your home folder.
3. Under **What they may see**, choose for each database. Every one starts at Nothing.
4. Ask in that app: "How many orders are in each status in my local shop database?"

| Setting | What the other app sees |
|---|---|
| Nothing | Not even that the database exists |
| Tables | Names of tables and columns, and their Meaning. It can't run anything |
| Rows | It also runs queries that only read, without asking you, and gets up to 500 rows for each |

Rows go to that app's AI provider. For a protected environment you type the database's name before rows are shared.

- **It can't change anything.** An `UPDATE` or a `CREATE` it writes opens in Query, for you to read and run.
- **Columns marked Personal are held back,** and the schemas and tables you limited the AI to hold here too.
- **Sequelizer must be open.** If a connection asks for its password each time, open it first.
- **What they asked** lists every query, which app wrote it and what came of it. Each opens in Query.

Turn the switch off and it ends at once for all of them. Turning AI off in Sequelizer, or for one connection, ends it
there as well.

## What is sent

This is what Sequelizer sends to the provider you set up. What another app sends to its own is under
[Other AI apps](#other-ai-apps).

| | |
|---|---|
| Always, once you ask | Your question, the names and types of the tables involved, and what is known of them |
| Unless you turn it off | The SQL you are working on, and up to three saved queries or questions named like what you ask |
| Only if you allow it | Rows and common values from the tables. Protected environments start without |
| Never | Passwords and keys |

Mark a column **Personal** on its table's Meaning tab, and its values are left out or sent as `<redacted>`,
as you choose. A query that would work one into something else is refused.

Every statement the AI runs is recorded on this Mac, with who approved it.
