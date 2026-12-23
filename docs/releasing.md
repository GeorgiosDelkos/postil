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

1. Everything meant for it is on `main`, with its checks green, and a dry run of `main` passed.
2. The version in `Cargo.toml` is the new one (and in `Cargo.lock`: `cargo check` writes it), merged
   by a pull request. The first release is `0.1.0`, which it already says.
3. When a stored file changed its format since the last release, the notes say so, with the link
   to [Going back](updates.md#going-back-to-the-previous-version).
4. Tag the commit of `main` and push the tag:

   ```sh
   git fetch origin
   git tag v0.1.0 origin/main
   git push origin v0.1.0
   ```

5. Approve the `release` deployment. The release is a draft until the zip and its checksum are on
   it, then public.
6. Download it from the releases page in a browser, so macOS marks it as downloaded, and open it:
   Gatekeeper asks once and names no unknown developer. Try dictation, and an agent run: both
   depend on what the signed app may do, which an unsigned build does not show.
7. Edit the release's notes.

The first release does not reach copies built with `scripts/install.sh`: such a copy never replaces
itself, and one that is also `0.1.0` sees nothing newer. Install the first one by hand.

## When a release is bad

- Mark it as a prerelease (`gh release edit vX.Y.Z --prerelease`), or delete it: Postil asks for the
  latest full release, so it is offered to nobody else.
- Copies that already updated stay on it, since Postil never offers an older version. Fix it with a
  higher version. Never move a tag or replace a published zip.
