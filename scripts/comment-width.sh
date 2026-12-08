#!/usr/bin/env bash
# Fails on a Rust comment line past 100 columns, the width rustfmt keeps code to. rustfmt
# leaves comments as they are on stable (`wrap_comments` is nightly-only), so this keeps them
# to it. A line with a URL in it is let through: a link cannot be split.
#
# Usage: scripts/comment-width.sh [FILE...], every tracked .rs file unless given.
set -euo pipefail

if [ "$#" -eq 0 ]; then
  git ls-files -z '*.rs' | xargs -0 "$0"
  exit
fi
awk 'length > 100 && /^[ \t]*\/\// && !/:\/\// {
       print FILENAME ":" FNR ": a comment past 100 columns"; bad = 1
     }
     END { exit bad }' "$@"
