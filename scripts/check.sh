#!/usr/bin/env bash
# The checks a change must pass before it is marked ready, defined once: CI's jobs, the prek
# hooks, the Stop hook in .claude/settings.json and a person at the terminal all run these
# parts, so a command or a pinned version changes here and nowhere else.
#
# Usage: scripts/check.sh [PART...], `all` unless given. The parts:
#   rustfmt        cargo fmt --check
#   comment-width  comments within the formatters' 100 columns (scripts/comment-width.sh)
#   layout         the blank line before a return in the Rust (tools/layout-check)
#   oxlint         the page's JavaScript linted, the layout rule included
#   oxfmt          the page's JavaScript format-checked
#   node           the page's tests alone, under Node
#   fast           all of the above: no build of Postil, a minute or less once cached
#   page           oxlint and oxfmt, as check.yml's page job runs them
#   clippy         clippy with all features and with none, warnings denied
#   test           the library's tests (cargo test --locked --lib)
#   all            fast, clippy and test
# A group (fast, page, all) runs every one of its parts, even after one fails, so a single run
# reports every failure; it shows a part's output only when that part fails.
set -euo pipefail

self="$(cd "$(dirname "$0")" && pwd)/$(basename "$0")"
cd "$(dirname "$self")/.."

# npx keeps its downloads in npm's cache, which must be writable: ~/.npm is not in a sandbox.
# The page's tools run no install scripts, as in CI.
export npm_config_cache="${npm_config_cache:-${TMPDIR:-/tmp}/postil-npm-cache}"
export npm_config_ignore_scripts=true

# The command, shown before it runs, so a failure in a long run names its check.
run() {
  printf '==> %s\n' "$*" >&2
  "$@"
}

# Each part in a process of its own, so a failure ends that part and not the group. Fails when
# any part failed, after naming them all.
every() {
  local name out failed=()

  out=$(mktemp "${TMPDIR:-/tmp}/check.XXXXXX")
  for name in "$@"; do
    if "$self" "$name" >"$out" 2>&1; then
      printf '==> %s: ok\n' "$name" >&2
    else
      cat "$out" >&2
      printf '==> %s: FAILED\n' "$name" >&2
      failed+=("$name")
    fi
  done
  rm -f "$out"

  if [ "${#failed[@]}" -gt 0 ]; then
    printf '==> failed: %s\n' "${failed[*]}" >&2

    return 1
  fi
}

part() {
  case "$1" in
    rustfmt)
      run cargo fmt --check
      ;;
    comment-width)
      run scripts/comment-width.sh
      ;;
    layout)
      run cargo run --quiet --locked --release --manifest-path tools/layout-check/Cargo.toml -- \
        src tests tools/layout-check/src
      ;;
    oxlint)
      run npx --yes oxlint@1.93.0 --deny-warnings \
        ui/ tests/e2e/ tests/fake-agent.mjs scripts/oxlint-layout.mjs
      ;;
    oxfmt)
      run npx --yes oxfmt@0.78.0 --check \
        'ui/**/*.js' 'tests/e2e/**/*.js' tests/fake-agent.mjs scripts/oxlint-layout.mjs
      ;;
    node)
      run node --test ui/*.test.js
      ;;
    page)
      every oxlint oxfmt
      ;;
    fast)
      every rustfmt comment-width layout oxlint oxfmt node
      ;;
    clippy)
      # CARGO_BUILD_WARNINGS rather than `-D warnings` in RUSTFLAGS: the build stays shared
      # with `cargo test` instead of compiling the crate again with other flags.
      run env CARGO_BUILD_WARNINGS=deny cargo clippy --locked --all-targets --all-features
      run env CARGO_BUILD_WARNINGS=deny cargo clippy --locked --all-targets --no-default-features
      ;;
    test)
      run cargo test --locked --lib
      ;;
    all)
      every rustfmt comment-width layout oxlint oxfmt node clippy test
      ;;
    *)
      printf 'check.sh: no part named %s\n' "$1" >&2
      sed -n '6,17p' "$self" >&2
      return 2
      ;;
  esac
}

if [ "$#" -eq 0 ]; then
  set -- all
fi

for name in "$@"; do
  part "$name"
done
