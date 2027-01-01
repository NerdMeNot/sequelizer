# Troubleshooting

**It won't connect.** See [When it won't connect](connecting.md#when-it-wont-connect).

**"Sequelizer is already open."** Only one copy can use its file at a time. Quit the other one.

**"Sequelizer couldn't open its own file."** The message says why, and the file is left as it was. **Try Again** reads
it once more. **Start Afresh…** begins with an empty one: the old file and its passwords are renamed, not deleted,
and stay in the same folder.

**It was made by a newer version.** An older Sequelizer won't open a file a newer one has upgraded. Install the newer
one again. Or go back to the copy it made: quit, move `sequelizer.db`, `sequelizer.db-wal` and `sequelizer.db-shm` out of
[the folder](../README.md#your-data-and-removing-the-app), and rename `sequelizer.db.before-upgrade` to `sequelizer.db`.
What you did since the upgrade isn't in it.

**An update didn't work.** The version you have is left as it was. The message says why, and **Try again** starts over.
If Sequelizer says to drag it into Applications first, quit it, do that, and open it from there. You can always
download the newest version from [the releases](https://github.com/NerdMeNot/sequelizer/releases) and replace the app
yourself: what you have stays.

**A table is missing.** Press Refresh at the top of Explorer, and check the schema beside it. Your login sees only
what it has been given.

**I can't change a row.** The table needs a key, and your login needs the right to change it. A value too long to be
read whole in the grid can't be changed there: use SQL in Query.

**Optimise is empty.** The server may not be keeping statistics yet, or has only just begun. The page says which.

**There is no Converse.** AI is off, for the app or for this connection. Both switches are in Settings › General.

**An answer in Converse is wrong or odd.** Help › Copy Conversation for Debugging… gives you its steps as text to share.
[What is in it](ai.md#when-an-answer-goes-wrong).

**It crashed.** Open it again and pick Help › Report a Problem…. The report starts with where in the code it stopped and
the versions of the app and macOS. Nothing from your databases is in it, and you read it before you send it.

Still stuck? [Open an issue](https://github.com/NerdMeNot/sequelizer/issues). It is public, so leave out passwords,
hosts and anything from your databases.
