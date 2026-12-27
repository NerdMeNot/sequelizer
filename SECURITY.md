# Security

Sequelizer holds database passwords and AI keys, so please report a weakness privately, not in a public
issue: on GitHub, open this repository's **Security** tab and choose **Report a vulnerability**.

Say what you did, what happened, and which version it was (Sequelizer › About Sequelizer). Leave out
passwords, hosts and rows.

Only the newest release gets fixes.

## What it keeps, and where

- Passwords and keys are in `~/Library/Application Support/Sequelizer/sequelizer.secrets`, a file only
  your macOS account can read. It is **not encrypted**: anything running as you can read it. Turn on
  FileVault. The macOS Keychain is planned.
- Statements you run are kept in the history beside it, with whatever values they hold.
- Nothing is sent anywhere but to your databases and, when you turn AI on, to the provider you chose.
