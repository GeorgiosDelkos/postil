#!/usr/bin/env bash
# Claude Code's Stop hook (.claude/settings.json): before Claude ends its turn with code changed,
# runs `scripts/check.sh fast`, and on a failure sends Claude back to work with the output. The
# checks need no build of Postil, so they take a minute or less once cached.
#
# Claude Code reads the exit code: 2 blocks the stop and hands stderr to Claude, 0 lets it stop,
# and any other code is a broken hook. So every path ends in 0 or 2: a missing tool or a
# directory that cannot be entered lets Claude stop, with a note, instead of failing the hook.
#
# Claude is sent back at most three times in a row. The count is kept per session, outside the
# working tree, and starts again at the next stop that no Stop hook caused: Claude Code sets
# `stop_hook_active` while Claude is continuing because of one.
set -uo pipefail

max_blocks=3

note() {
  printf 'on-stop: %s\n' "$*" >&2
}

input=$(cat)

if ! command -v jq >/dev/null 2>&1; then
  note "jq is not installed, so the checks were not run"
  exit 0
fi

session_id=$(jq -r '.session_id // "unknown"' <<<"$input" 2>/dev/null | tr -cd 'A-Za-z0-9_-')
stop_hook_active=$(jq -r '.stop_hook_active // false' <<<"$input" 2>/dev/null)
cwd=$(jq -r '.cwd // empty' <<<"$input" 2>/dev/null)

# The repository Claude worked in: the session's directory, which may be a worktree, else the
# project the hook was registered for.
root=$(git -C "${cwd:-${CLAUDE_PROJECT_DIR:-.}}" rev-parse --show-toplevel 2>/dev/null)
if [ -z "$root" ] || ! cd "$root"; then
  note "not in a git repository, so the checks were not run"
  exit 0
fi

if [ ! -x scripts/check.sh ]; then
  exit 0
fi

# Changes to tracked files and new files in the code's directories; a change to the docs alone
# needs none of the checks.
changed=$(git status --porcelain --untracked-files=all -- src tests ui tools scripts .github)
if [ -z "$changed" ]; then
  exit 0
fi

for tool in cargo node npx; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    note "$tool is not installed, so the checks were not run"
    exit 0
  fi
done

state="${TMPDIR:-/tmp}/postil-stop-hook"
counter="$state/${session_id:-unknown}"
if ! mkdir -p "$state"; then
  note "cannot write $state, so the checks were not run"
  exit 0
fi

if [ "$stop_hook_active" != "true" ]; then
  rm -f "$counter"
fi
blocks=$(cat "$counter" 2>/dev/null || echo 0)
case "$blocks" in
  '' | *[!0-9]*) blocks=0 ;;
esac

if [ "$blocks" -ge "$max_blocks" ]; then
  note "scripts/check.sh fast still fails after $max_blocks tries; stopping anyway"
  exit 0
fi

log="$state/${session_id:-unknown}.log"
if CARGO_TERM_COLOR=never scripts/check.sh fast >"$log" 2>&1; then
  rm -f "$counter" "$log"
  exit 0
fi

echo $((blocks + 1)) >"$counter"
{
  printf 'scripts/check.sh fast failed (try %d of %d). Fix it before stopping. ' \
    $((blocks + 1)) "$max_blocks"
  printf 'The end of its output:\n\n'
  # Plain text: the output goes to Claude, not to a terminal, and rustfmt colours its diff
  # whatever it is told.
  tail -n 60 "$log" | perl -pe 's/\e(\[[0-9;]*[A-Za-z]|\([A-Z0-9])//g'
} >&2

exit 2
