# Releasing Postil

For the owner. `.github/workflows/release.yml` builds, signs, notarizes and publishes; its head
explains the two jobs and the three locks that keep a release to the owner. This is what to do
around it. What an installed copy accepts as an update is in [updates.md](updates.md).

## Once, before the first release

1. **The signing secrets.** The Environment `release` (GitHub › Settings › Environments) needs all
   seven, and the sign job stops with the names of those missing:

   | Secret | What it is |
   | --- | --- |
   | `APPLE_CERTIFICATE` | The Developer ID Application certificate with its key, a `.p12` exported from Keychain Access, in base64 |
   | `APPLE_CERTIFICATE_PASSWORD` | The password given at that export |
   | `APPLE_SIGNING_IDENTITY` | `Developer ID Application: Name (TEAMID)` |
   | `APPLE_TEAM_ID` | The 10-character team id |
   | `APPLE_API_ISSUER` | The App Store Connect issuer id |
   | `APPLE_API_KEY` | The App Store Connect key id |
   | `APPLE_API_KEY_P8` | The text of `AuthKey_<id>.p8` |

   `gh secret set NAME --env release < file` sets one without its value on the command line.

2. **A dry run.** `gh workflow run release.yml --ref main`, then approve the `release` deployment
   on the run's page. It does everything but publish. The run keeps the unsigned app only, so what
   a dry run proves of the signed one is what its checks say.

## Each release

1. The version in `Cargo.toml` is the new one (and in `Cargo.lock`: `cargo check` writes it), merged
   to `main` by a pull request. The first release is `0.1.0`, which it already says.
2. `main` is green, and a dry run of that commit passed. Note the commit: it is the one to tag.
3. Write the notes in a draft release. The update sheet shows them as soon as the release is out,
   so they cannot wait. When a stored file changed its format since the last release, they say so,
   with the link to [Going back](updates.md#going-back-to-the-previous-version).

   ```sh
   gh release create v0.1.0 --draft --title "Postil v0.1.0" --notes-file notes.md
   ```

4. Tag that commit and push the tag:

   ```sh
   git tag v0.1.0 <commit>
   git push origin v0.1.0
   ```

5. Approve the `release` deployment. The workflow puts the zip and its checksum on the draft, and
   then publishes it.
6. Download it from the releases page in a browser, so macOS marks it as downloaded, and open it:
   Gatekeeper asks once and names no unknown developer. Try dictation, and an agent run: both
   depend on what the signed app may do, which an unsigned build does not show.

When a run of the tag fails for a passing reason, run its failed jobs again within 7 days, while
the built app is kept. When the code must change, release a higher version: a tag is never moved.
Take the draft along: `gh release edit vOLD --tag vNEW --title "Postil vNEW"`.

The first release does not reach copies built with `scripts/install.sh`: such a copy never replaces
itself, and one that is also `0.1.0` sees nothing newer. Install the first one by hand.

## When a release is bad

- Delete the release (`gh release delete vX.Y.Z`), leave its tag, and do not run its workflow
  again, which would publish it anew. Postil then offers it to nobody new, and a copy that had already found it cannot download it. Marking it as a prerelease
  only stops new offers: its files can still be downloaded.
- Copies that already updated stay on it, since Postil never offers an older version. Fix it with a
  higher version. Never replace a published zip.
