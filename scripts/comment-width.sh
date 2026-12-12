#!/usr/bin/env bash
# Fails on a comment line past 100 columns, the width rustfmt and oxfmt keep code to. Neither
# wraps comments (rustfmt's `wrap_comments` is nightly-only), so this keeps them to it, in the
# Rust and the JavaScript. A line with a URL in it is let through: a link cannot be split.
# Columns are characters, as the formatters count them, not bytes: an em dash is one.
#
# Usage: scripts/comment-width.sh [FILE...], every tracked .rs, .js and .mjs file outside
# ui/vendor unless given.
set -euo pipefail

if [ "$#" -eq 0 ]; then
  git ls-files -z --cached --others --exclude-standard '*.rs' '*.js' '*.mjs' ':!ui/vendor/**' \
    | while IFS= read -r -d '' f; do
        if [ -f "$f" ]; then printf '%s\0' "$f"; fi
      done \
    | xargs -0 "$0"
  exit
fi
perl -CSD -ne '
  if (length($_) - (/\n\z/ ? 1 : 0) > 100 && m{^[ \t]*//} && !m{://}) {
    print "$ARGV:$.: a comment past 100 columns\n"; $bad = 1;
  }
  close ARGV if eof;
  END { exit($bad ? 1 : 0) }
' "$@"
