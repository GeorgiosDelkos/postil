#!/usr/bin/env bash
# Fails on a comment line past 100 columns, the width rustfmt and oxfmt keep code to. Neither
# wraps comments (rustfmt's `wrap_comments` is nightly-only), so this keeps them to it, in the
# Rust and the JavaScript. A line with a URL in it is let through: a link cannot be split.
# Columns are characters, as the formatters count them, not bytes: an em dash is one.
#
# Usage: scripts/comment-width.sh [FILE...], every tracked .rs, .js and .mjs file outside
# ui/vendor unless given.
set -euo pipefail

check_files() {
  perl -COE -e '
    my $bad = 0;
    my $from_stdin = !@ARGV;
    my @files;
    if ($from_stdin) {
      local $/ = "\0";
      @files = <STDIN>;
      chomp @files;
    } else {
      @files = @ARGV;
    }
    for my $file (@files) {
      next if $from_stdin && !-f $file;
      open(my $fh, "<:encoding(UTF-8)", $file) or die "$file: $!\n";
      while (my $line = <$fh>) {
        if (length($line) - ($line =~ /\n\z/ ? 1 : 0) > 100
          && $line =~ m{^[ \t]*//}
          && $line !~ m{://})
        {
          print "$file:$.: a comment past 100 columns\n";
          $bad = 1;
        }
      }
      close $fh;
    }
    exit($bad ? 1 : 0);
  ' -- "$@"
}

if [ "$#" -eq 0 ]; then
  root="$(cd "$(dirname "$0")/.." && pwd)"
  cd "$root"
  git ls-files -z --cached --others --exclude-standard '*.rs' '*.js' '*.mjs' ':!ui/vendor/**' \
    | check_files
else
  check_files "$@"
fi
