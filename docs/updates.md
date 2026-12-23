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
does not hold that Developer ID cannot get an app installed in Postil's place.

They can still make Postil download a zip of theirs, up to 100 MB, and have the Mac's `ditto`
unpack it, because a signature can only be read from an unpacked app. That is as far as it goes:
the zip is unpacked into a folder of its own that only you can read, `ditto` keeps what it
unpacks inside that folder (a test runs the real tool on zips made to write outside it), it is
stopped after two minutes, and the folder is removed whatever the outcome. What was unpacked
must be `Postil.app` alone, a real folder of at most 1 GiB in 20,000 files, before any other
tool reads it. Nothing in it is run.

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

The running app's own signature is read when a check finds a newer release, before the
update is offered: what `codesign --display` shows (as in 4), and `codesign --verify --strict`
against the same requirement as 3, without `--deep`. A copy that fails it is only told of the
update, so nothing is downloaded to install. So is a copy in a folder Postil cannot write to
(an app an administrator installed, say): the sheet says so and links the release page.

## The install

The download is unpacked in a folder only you can read, beside the installed app, so that
replacing it is two renames on one volume: the installed bundle moves aside, the new one moves
in. If the second rename fails the first is undone. Quitting Postil waits for the two renames,
and none begins once it is quitting, so it never exits with the app half replaced; a quit
before them ends the download and leaves the installed app as it was. The old bundle then goes
to the Trash as `Postil <its version>.app`; to go back, quit Postil and move that one into
Applications in the new one's place (the Finder's Put Back does not apply: its place is the
work folder, which is gone). If any step or check fails, the installed app is left exactly as
it was, the sheet says why, and the release page is one click away.

A work folder that a crash left behind (`.Postil-update-<number>`, beside the app) is removed
by the next install once it is an hour old, unless it holds an app: that would be the previous
one, kept because neither rename could be undone, and the sheet names where it is.

After an install the sheet offers **Relaunch**: a draft note is asked about first, then Postil
quits as its menu's Quit does and the new version opens. If Postil has not quit within 20
seconds, nothing is opened, then or at a later quit.

## Going back to the previous version

**The app.** Quit Postil, and put the previous `Postil <its version>.app` from the Trash in the new
one's place in Applications, named `Postil.app`; or download that version from the releases page.
The older app then says that the newer one exists; it installs nothing by itself.

**Your files.** Each file Postil keeps has a format version, and an older Postil never saves over
a file of a newer format, but for Settings › "Reset to defaults…", which asks first. If no format
changed between the two versions, there is nothing to do. If one did, the older app says so, or
shows nothing where that file's content was:

| File of a newer format | What the older app does |
| --- | --- |
| `~/.config/postil/settings.json` | Uses the defaults, says so, and saves no setting |
| `review.json` (notes), `threads.json`, `analysis.json` (diagrams) | Says the file's version, and cannot open them |
| `runs/R<n>.jsonl` | Does not read that run |
| `pipelines.json`, plans, Autopilot's files, the Hub's | Shows none, and saves none |

**Before opening a version whose notes say that a format changed:** turn Autopilot off, quit
Postil, and copy `~/.config/postil` and, for each folder you open in Postil, linked worktrees included, the folder
`postil` in its git directory (`git rev-parse --git-dir`, run in that folder, names it).
Then turn Autopilot on again. The copy has it off, so that going back does not start it before you
have looked.

**To go back to those copies:**

1. Apply, push or finish what is open. Then quit Postil.
2. Move the newer folders aside, and put the copies in their place.
3. Copy `runs/active.lock` from each newer `postil` folder over the restored one. It holds the last
   run number given; without it a new run takes a number already used, and can fail on the
   worktree that number still has.
4. If the copy was made with Autopilot on, set `enabled` under `autopilot` to `false` in the restored
   `~/.config/postil/settings.json`. The older records do not know what Autopilot started since, so
   it could start the same work again.
5. Put the older app in place, and open it.

Notes, plans, settings and runs made in the newer version are then only in the folders moved
aside. Keep those to read, but do not put them back once the older app has run. The commits of
threads made since are still in git, on the branches `postil/…`. The older app frees such a
thread's worktree only when it is clean and holds nothing found nowhere else; any other stays in
`~/.postil/worktrees`, or in `.postil/worktrees` at the root of the repository's own volume.

## For a release

`.github/workflows/release.yml` publishes `SHA256SUMS.txt` beside
`Postil-<tag>-macos-arm64.zip`. A release without it is announced, and not installed. Before it
publishes, the workflow unpacks the zip it made and holds the copy to checks 3, 5 and 6 with
the same requirement text, so a release the updater would refuse is not published. To check a
download by hand:

```sh
shasum -a 256 -c SHA256SUMS.txt
codesign --verify --deep --strict --verbose=2 Postil.app
spctl --assess --type execute --verbose=2 Postil.app
```
