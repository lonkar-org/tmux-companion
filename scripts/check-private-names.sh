#!/usr/bin/env bash
# Refuse names that belong to a private setup: hosts, sessions, home paths,
# a dotfiles repository. This repository is public, and one of those written
# into a test, a doc or a commit message stays in its history after the line
# is gone.
#
# usage:
#   scripts/check-private-names.sh              every tracked file
#   scripts/check-private-names.sh A..B         lines added in A..B and the
#                                               messages of its commits
#
# The names are not in this repository, since listing them here would publish
# them. They are read from $PRIVATE_NAMES_FILE, default
# ~/.config/git/private-names: one regular expression per line, matched
# without regard to case, `#` starting a comment. Without that file this says
# so and passes, which is what CI and every other contributor get; the check
# is for the machine whose names they are.
#
# .githooks/pre-push runs the second form on what a push sends, and `just ci`
# runs the first. Added after commits naming a private dotfiles repository
# and private hosts reached main (2026-10-26): reading the diff by eye before
# a push had caught some and not others.
set -euo pipefail

list=${PRIVATE_NAMES_FILE:-$HOME/.config/git/private-names}
if [ ! -r "$list" ]; then
  echo "private-names: no list at $list; skipped"
  exit 0
fi

patterns=$(mktemp)
trap 'rm -f "$patterns"' EXIT
sed -e 's/[[:space:]]*#.*$//' -e '/^[[:space:]]*$/d' "$list" >"$patterns"
if [ ! -s "$patterns" ]; then
  echo "private-names: $list has no patterns; skipped"
  exit 0
fi

cd "$(git rev-parse --show-toplevel)"
found=0
if [ $# -eq 0 ]; then
  # rg rather than git grep: the patterns are written for one engine, and the
  # range form below needs rg anyway.
  if git ls-files -z | xargs -0 rg -n -i -f "$patterns" --; then
    found=1
  fi
else
  range=$1
  if git diff --no-color -U0 "$range" | rg '^\+' | rg -v '^\+\+\+ ' | rg -n -i -f "$patterns"; then
    found=1
  fi
  if git log --format='%h %B' "$range" | rg -n -i -f "$patterns"; then
    found=1
  fi
fi

if [ "$found" -eq 1 ]; then
  echo "private-names: the lines above match $list; use a generic name" >&2
  exit 1
fi
echo "private-names: clean"
