# Updates

Postil looks for its own updates in the GitHub Releases of `GeorgiosDelkos/postil`, and nowhere
else. The code is `src/update.rs`; the sheet is `ui/update-dialog.js`.

## When it asks

- **Postil › Check for Updates…** asks GitHub at once and says what it found, or why it could
  not ask.
- **In the background**, once a day at most, when Settings › Look › "Check for updates" is on
  (the default). A newer release is said in a few words at the bottom of the window; a check
  that fails says nothing and is tried again later. The time of the last check is kept in
  `~/.config/postil/update.json`.

Each check is one request, `GET https://api.github.com/repos/GeorgiosDelkos/postil/releases/latest`,
made with the Mac's own `/usr/bin/curl`. It carries `User-Agent: postil/<version>` and nothing
of yours: no identifier, no repository, no token. Only a release that is neither a draft nor a
prerelease, with a tag `vX.Y.Z` greater than the running version, is an update.

## What is trusted

The running app's own code signature, not GitHub. An update is installed only when it is signed
with a Developer ID of the **team that signed the app you are running**, under Postil's bundle
identifier, and notarized by Apple. Someone who could publish a release in the repository but
does not hold that Developer ID cannot get anything installed.

So a copy that is not signed that way has nothing to hold an update to, and never replaces
itself: a `cargo run` build, an ad-hoc `scripts/install.sh` build, one signed with a
development certificate, an Intel build (releases are Apple Silicon only), or an app macOS runs
from a read-only translocated copy. Such a copy tells you an update exists and links its
release page.

## The checks before anything is installed

All of these must pass, in this order. A tool that cannot be run counts as a check that failed.

1. **Origin.** The zip and `SHA256SUMS.txt` are fetched from
   `https://github.com/GeorgiosDelkos/postil/releases/download/<tag>/<name>`, an address built
   from the tag, and the address GitHub's reply names for each must be exactly that one. `curl`
   is held to https, redirects included.
2. **SHA-256.** The zip's digest is the one `SHA256SUMS.txt` lists for it. The list comes from
   the same release, so this catches a damaged or swapped file, not a forged release: that is
   what the next checks are for.
3. **Code signature.** `codesign --verify --deep --strict` accepts the unpacked `Postil.app`
   against a requirement that names Apple's Developer ID certificate chain, the identifier
   `io.github.georgiosdelkos.postil`, and the running app's team as the signing certificate's
   organizational unit.
4. **Signer.** What `codesign --display` shows is a `Developer ID Application` signature with
   that `TeamIdentifier` and identifier.
5. **Notarization.** `spctl --assess --type execute` accepts the app with
   `source=Notarized Developer ID`. (`xcrun stapler validate` is not run: it needs Xcode's
   command line tools, which a Mac that only runs Postil does not have. The release workflow
   runs it before it publishes.)
6. **Version.** The app's `CFBundleShortVersionString` is the release's version, so an older
   signed build offered under a newer tag is refused.

The running app's own signature is checked the same way (3 and 4) before any download starts.

## The install

The download is unpacked in a folder only you can read, beside the installed app, so that
replacing it is two renames on one volume: the installed bundle moves aside, the new one moves
in. If the second rename fails the first is undone. The old bundle then goes to the Trash, from
where it can be put back. If any step or check fails, the installed app is left exactly as it
was, the sheet says why, and the release page is one click away.

After an install the sheet offers **Relaunch**: Postil quits as its menu's Quit does (a draft
note is asked about first) and the new version opens.

## For a release

`.github/workflows/release.yml` publishes `SHA256SUMS.txt` beside
`Postil-<tag>-macos-arm64.zip`. A release without it is announced, and not installed. To check a
download by hand:

```sh
shasum -a 256 -c SHA256SUMS.txt
codesign --verify --deep --strict --verbose=2 Postil.app
spctl --assess --type execute --verbose=2 Postil.app
```
