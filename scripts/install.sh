#!/usr/bin/env bash
# Builds Postil.app (scripts/bundle.sh) and installs it in /Applications, or in ~/Applications
# when /Applications is not writable, so Launchpad, Spotlight and Finder find it. A Postil.app
# already there goes to the Trash, never deleted outright: it can be put back.
#
# Usage: scripts/install.sh [DIR], DIR being where to install instead. Quit Postil first: a
# running copy keeps running the old build until it is quit. Needs what scripts/bundle.sh
# needs, and macOS's `trash` (macOS 15 and later) and `ditto`. With POSTIL_SIGN_IDENTITY set,
# it signs (and with POSTIL_NOTARY_PROFILE, notarizes) the bundle through scripts/sign.sh
# before installing it.
set -euo pipefail

usage="usage: scripts/install.sh [DIR]"
root="$(cd "$(dirname "$0")/.." && pwd)"

# The arguments are checked before the build, which takes a minute: a mistake fails at once.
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
  dest="$1"
elif [[ -w /Applications ]]; then
  dest=/Applications
else
  dest="$HOME/Applications"
fi

# `/usr/bin/trash` is needed only once an app is there, after the build: a reinstall without it
# would fail then, and leave the staged copy behind. Use macOS's built-in path directly so a
# third-party `trash` earlier on PATH cannot shadow it.
if [[ ! -x /usr/bin/trash ]]; then
  echo "scripts/install.sh needs macOS's /usr/bin/trash command, macOS 15 and later" >&2
  exit 2
fi

# A notary profile without a certificate would be ignored, and an unsigned app installed.
if [[ -n "${POSTIL_NOTARY_PROFILE:-}" && -z "${POSTIL_SIGN_IDENTITY:-}" ]]; then
  echo "POSTIL_NOTARY_PROFILE is set but POSTIL_SIGN_IDENTITY is not: set both, or neither" >&2
  exit 2
fi

target_dir="${CARGO_TARGET_DIR:-$root/target}"
if [[ "$target_dir" != /* ]]; then
  target_dir="$root/$target_dir"
fi
built_app="$target_dir/release/Postil.app"
"$root/scripts/bundle.sh"
if [[ -n "${POSTIL_SIGN_IDENTITY:-}" ]]; then
  "$root/scripts/sign.sh" "$built_app"
fi

mkdir -p "$dest"
# Copied in beside the old one first, so a copy that fails leaves the installed app as it was.
# ditto keeps the bundle's extended attributes and symbolic links as Finder would.
staged="$dest/.Postil.app.installing"
if [[ -e "$staged" || -L "$staged" ]]; then
  /usr/bin/trash "$staged"
fi
ditto "$built_app" "$staged"
if [[ -e "$dest/Postil.app" || -L "$dest/Postil.app" ]]; then
  /usr/bin/trash "$dest/Postil.app"
fi
mv "$staged" "$dest/Postil.app"
echo "installed $dest/Postil.app"
