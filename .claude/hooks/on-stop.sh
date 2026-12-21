#!/usr/bin/env bash
# Claude Code's Stop hook (.claude/settings.json): before Claude ends its turn with code changed,
# runs `scripts/check.sh fast`, and on a failure sends Claude back to work with the output. The
# checks need no build of Postil, so they take a minute or less once cached. Changed means in the
# working tree or in the branch's commits since it left main: agents here commit, and often
# push, before they stop.
#
# Claude Code reads the exit code: 2 blocks the stop and hands stderr to Claude, 0 lets it stop,
# and any other code is a broken hook. So every path ends in 0 or 2: a missing tool or a
# directory that cannot be entered lets Claude stop, with a note, instead of failing the hook.
#
# The result is kept per state of the code (HEAD, the changes to it, and the new files), outside
# the working tree: a state that passed is not checked again, so a turn that changed nothing
# stops at once, and a state that fails sends Claude back at most three times in all, so a
# failure Claude cannot fix (npx with no network) does not cost three tries on every turn.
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

# The code's directories and the files that configure its build, lints and formatters; a change
# to the docs alone needs none of the checks.
paths=(
  src tests ui tools scripts .github
  Cargo.toml Cargo.lock rust-toolchain.toml rustfmt.toml .rustfmt.toml clippy.toml deny.toml
  .oxlintrc.json .oxfmtrc.json package.json package-lock.json
)

# Where the branch left main: the remote's default branch, else origin/main, else the branch's
# upstream. With none of them, the working tree alone is looked at.
base=""
for ref in origin/HEAD origin/main '@{upstream}'; do
  if base=$(git merge-base HEAD "$ref" 2>/dev/null) && [ -n "$base" ]; then
    break
  fi
  base=""
done

changed=$(git status --porcelain --untracked-files=all -- "${paths[@]}")
if [ -z "$changed" ] && [ -n "$base" ]; then
  changed=$(git diff --name-only "$base" HEAD -- "${paths[@]}")
fi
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
if ! mkdir -p "$state"; then
  note "cannot write $state, so the checks were not run"
  exit 0
fi
# A day's records are plenty: a state older than that is not coming back.
find "$state" -type f -mtime +1 -exec rm -f {} + 2>/dev/null

# The state of the code: HEAD, the changes to its tracked files, and the new files with their
# contents, each in the watched paths.
untracked=$(git ls-files --others --exclude-standard -- "${paths[@]}")
key=$(
  {
    git rev-parse HEAD
    git diff --binary HEAD -- "${paths[@]}"
    if [ -n "$untracked" ]; then
      printf '%s\n' "$untracked"
      git hash-object --stdin-paths <<<"$untracked"
    fi
  } 2>/dev/null | git hash-object --stdin
)
if [ -z "$key" ]; then
  key=unknown
fi
passed="$state/$key.passed"
counter="$state/$key.blocks"
log="$state/$key.log"

if [ -e "$passed" ]; then
  exit 0
fi

blocks=$(cat "$counter" 2>/dev/null || echo 0)
case "$blocks" in
  '' | *[!0-9]*) blocks=0 ;;
esac
if [ "$blocks" -ge "$max_blocks" ]; then
  note "scripts/check.sh fast failed $max_blocks times on this state of the code; not again"
  exit 0
fi

if CARGO_TERM_COLOR=never scripts/check.sh fast >"$log" 2>&1; then
  rm -f "$counter" "$log"
  touch "$passed"
  exit 0
fi

echo $((blocks + 1)) >"$counter"

# The failing parts' output, from its start, where the first failure is; then the line that
# names every failed part. Plain text: the output goes to Claude, not to a terminal, and
# rustfmt colours its diff whatever it is told.
max_lines=150
lines=$(wc -l <"$log" | tr -d ' ')
{
  printf 'scripts/check.sh fast failed (try %d of %d). Fix it before stopping.\n\n' \
    $((blocks + 1)) "$max_blocks"
  head -n "$max_lines" "$log"
  if [ "${lines:-0}" -gt "$max_lines" ]; then
    printf '... %d lines more in %s\n' $((lines - max_lines)) "$log"
    tail -n 1 "$log"
  fi
} | perl -pe 's/\e(\[[0-9;]*[A-Za-z]|\([A-Z0-9])//g' >&2

exit 2
