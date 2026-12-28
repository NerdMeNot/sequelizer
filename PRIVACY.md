# Privacy

Sequelizer has no account, no analytics and no server of its own. Nobody is told that you use it.

It talks to:

- **The databases you connect to**, and what is on the way there: SSH servers, proxies, the stores a lake's
  files are in, and your cloud's sign-in where a connection uses one.
- **The AI provider you chose**, only after you set one up and only when you ask it something. It is sent
  your question and the names and types of the tables involved. Rows, common values and your own SQL are
  sent as far as you allow in Settings, for each connection. What the provider does with them is in its
  own terms. With AI off, or a model on your own Mac, nothing goes to a provider.
- **GitHub**, to look for a newer version: only when you pick Check for Updates, or once a day if you turn that on
  in Settings › About. It asks for the list of versions, and says only that Sequelizer is asking. Like any site, GitHub
  sees your internet address. The new version comes from there too, once you press Update.
- **GitHub, in your browser**, when you pick Help › Report a Problem. A report starts with the app's version, macOS's, and where in the code it last crashed. You
  read it, and send it or don't.

Everything else stays in `~/Library/Application Support/Sequelizer` on your Mac: connections, passwords and
keys (in a file only your macOS account can read, not encrypted), questions, dashboards, conversations, and
the last 10,000 statements you ran on each database, which Clear, under History, deletes.
[README.md](README.md) says how to remove it all.
