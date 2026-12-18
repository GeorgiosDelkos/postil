#!/usr/bin/env bash
# Signs Postil.app with a Developer ID certificate and the hardened runtime, then notarizes and
# staples it, so it opens on other Macs without a Gatekeeper warning. Run it after
# scripts/bundle.sh; scripts/install.sh runs it when POSTIL_SIGN_IDENTITY is set.
#
# Contributors do not need this script: scripts/bundle.sh and scripts/install.sh, with no
# POSTIL_SIGN_IDENTITY set, make an unsigned app that runs on the Mac that built it. The official
# Postil.app is signed and notarized by the repository's owner alone, with the owner's Developer
# ID, in .github/workflows/release.yml. A bundle signed here with another Developer ID is that
# signer's own build, not a release of Postil, and must not be handed on as one.
#
# Usage: scripts/sign.sh [APP], APP being target/release/Postil.app unless given.
#
# It reads the credentials from the environment, so none of them is written in the repository:
#   POSTIL_SIGN_IDENTITY   the certificate's name as `security find-identity -v -p codesigning`
#                          lists it, such as "Developer ID Application: Name (TEAMID)". Required.
#   POSTIL_NOTARY_PROFILE  a notarytool keychain profile, made once from an App Store Connect
#                          API key with `xcrun notarytool store-credentials NAME --key
#                          AuthKey_XXXX.p8 --key-id ID --issuer ISSUER`; the key then lives in
#                          the keychain, and the .p8 file can go. Without it, it signs only.
#   POSTIL_NOTARY_KEYCHAIN the keychain that holds that profile, when it is not the default
#                          one: the release workflow keeps its own for one run.
set -euo pipefail

usage="usage: scripts/sign.sh [APP]"
root="$(cd "$(dirname "$0")/.." && pwd)"

if [[ $# -gt 1 ]]; then
  echo "$usage" >&2
  exit 2
fi
if [[ $# -eq 1 ]]; then
  case "$1" in
  -h | --help)
    echo "$usage"
    exit 0
    ;;
  "" | -*)
    echo "$usage" >&2
    exit 2
    ;;
  esac
fi
target_dir="${CARGO_TARGET_DIR:-$root/target}"
if [[ "$target_dir" != /* ]]; then
  target_dir="$root/$target_dir"
fi
app="${1:-$target_dir/release/Postil.app}"

if [[ -z "${POSTIL_SIGN_IDENTITY:-}" ]]; then
  echo "set POSTIL_SIGN_IDENTITY to the Developer ID certificate's name" >&2
  echo "(security find-identity -v -p codesigning lists them)" >&2
  echo "a local build needs no signing: scripts/bundle.sh alone makes an app that runs here" >&2
  echo "official releases are signed by the repository's owner, in CI" >&2
  exit 2
fi
if [[ ! -d "$app" ]]; then
  echo "no app at $app: run scripts/bundle.sh first" >&2
  exit 1
fi

# The hardened runtime is what notarization requires. Postil needs one exception from it,
# assets/Postil.entitlements: macOS holds Postil responsible for the agents it starts, so an
# agent's `osascript` sends Apple Events as Postil, which the runtime refuses without it. The
# webview's JIT runs in WebKit's own processes and needs none.
codesign --force --options runtime --timestamp \
  --entitlements "$root/assets/Postil.entitlements" \
  --sign "$POSTIL_SIGN_IDENTITY" "$app"
codesign --verify --strict --verbose=2 "$app"
echo "signed $app"

if [[ -z "${POSTIL_NOTARY_PROFILE:-}" ]]; then
  echo "not notarized: POSTIL_NOTARY_PROFILE is unset"
  exit 0
fi

profile=(--keychain-profile "$POSTIL_NOTARY_PROFILE")
if [[ -n "${POSTIL_NOTARY_KEYCHAIN:-}" ]]; then
  profile+=(--keychain "$POSTIL_NOTARY_KEYCHAIN")
fi
# Left in $TMPDIR for macOS to delete, not sent to the Trash, as in scripts/bundle.sh.
work="$(mktemp -d)"
# notarytool takes a zip, a disk image or a package, not a bare bundle.
ditto -c -k --keepParent "$app" "$work/Postil.zip"
# notarytool's exit status is not the verdict: it can exit 0 with a rejected submission, and a
# non-zero exit must not stop the script before Apple's log is fetched. The submission's status
# is the verdict, and on a rejection the log says why. A failure before any submission (no
# network, a bad profile) leaves no status.
xcrun notarytool submit "$work/Postil.zip" "${profile[@]}" \
  --wait --output-format json >"$work/submission.json" || true
if ! status="$(plutil -extract status raw -o - "$work/submission.json" 2>/dev/null)"; then
  echo "notarytool submit failed with no submission status; it said:" >&2
  cat "$work/submission.json" >&2
  exit 1
fi
if [[ "$status" != "Accepted" ]]; then
  id="$(plutil -extract id raw -o - "$work/submission.json")"
  echo "notarization $id: $status" >&2
  xcrun notarytool log "$id" "${profile[@]}" >&2
  exit 1
fi
# Stapling puts the notarization ticket in the bundle, so Gatekeeper accepts it offline too.
xcrun stapler staple "$app"
spctl --assess --type execute --verbose=2 "$app"
echo "notarized $app"
