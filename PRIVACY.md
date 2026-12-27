# Privacy

Sequelizer has no account, no analytics and no server of its own. Nobody is told that you use it.

It talks to:

- **The databases you connect to**, and what is on the way there: SSH servers, proxies, the stores a lake's
  files are in, and your cloud's sign-in where a connection uses one.
- **The AI provider you chose**, only after you set one up and only when you ask it something. It is sent
  your question and the names and types of the tables involved. Rows, common values and your own SQL are
  sent as far as you allow in Settings, for each connection. What the provider does with them is in its
  own terms. With AI off, or a model on your own Mac, nothing goes to a provider.
- **GitHub**, only when you pick Report a Problem or Check for Updates in the Help menu: your browser opens
  a page there. A report starts with the app's version, macOS's, and where in the code it last crashed. You
  read it, and send it or don't.

Everything else stays in `~/Library/Application Support/Sequelizer` on your Mac: connections, passwords and
keys (in a file only your macOS account can read, not encrypted), questions, dashboards, conversations, and
the last 10,000 statements you ran on each database, which Clear, under History, deletes.
[README.md](README.md) says how to remove it all.
