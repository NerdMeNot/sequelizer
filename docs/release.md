# Releasing Sequelizer

`scripts/release.sh` makes a signed, notarised disk image for this Mac's architecture. It uploads
nothing but to Apple, for its check. Try it first with `scripts/release.sh --dry-run`, which needs no
account; what that makes opens only on this Mac.

Sequelizer is given out as a download, not in the Mac App Store: the store's sandbox would not let it run
`kubectl` or `gcloud`, open any file by its path, or read an AWS profile.

## Once: what Apple needs

Both belong to the account holder. Never commit them, nor paste them anywhere.

1. **A Developer ID Application certificate.** Xcode › Settings › Accounts › your team › Manage
   Certificates… › + › Developer ID Application. (An "Apple Development" one is refused on other Macs.)
   `security find-identity -v -p codesigning` then lists it. Export it once, with a strong password, and
   keep that file somewhere safe: lost, it can't be fetched again.
2. **A key for the notary.** In App Store Connect: Users and Access › Integrations › App Store Connect
   API › Team Keys › +, with the Developer role. It can be downloaded once. Then:

   ```sh
   xcrun notarytool store-credentials sequelizer --key AuthKey_XXXX.p8 --key-id XXXX --issuer <issuer id>
   ```

   which keeps it in the Keychain under the name `sequelizer`.

## Each time

1. Set the version in `Cargo.toml` (`[workspace.package]`), run the checks in `AGENTS.md`, commit.
2. Build:

   ```sh
   export SEQUELIZER_SIGN_ID="Developer ID Application: <name> (<team id>)"
   export NOTARY_PROFILE=sequelizer
   scripts/release.sh
   ```

   It refuses a tree with uncommitted changes, and a program that names a folder of the Mac it was built
   on. It leaves the image, its sha256 and `Sequelizer.dSYM` in `target/dist`. **Keep the dSYM** with the
   version: it turns a crash report's addresses into names, and can't be made again.
3. Open the image on a Mac, or an account, that never had Sequelizer. It must open with no warning beyond
   "downloaded from the Internet".
4. Upgrade a copy of a real store with it: the store is copied to `sequelizer.db.before-upgrade` first,
   and the older version refuses a store the newer one has upgraded.
5. Tag the commit `v<version>`, and publish the image with its sha256 and the notes in `docs/releases/`, as a
   pre-release while it is an alpha.
6. Put its size and address in the website's download section, and only then push that: it goes live.

If Apple refuses it, `xcrun notarytool log <submission id> --keychain-profile sequelizer` says why.
