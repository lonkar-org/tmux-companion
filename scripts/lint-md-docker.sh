#!/usr/bin/env bash
#
# markdownlint over the repository in a node container, for a machine whose
# own node can't run `just lint-md`.
#
# usage:
#   scripts/lint-md-docker.sh PACKAGE [ARGS...]
#   just lint-md-docker                      every Markdown file, as lint-md
#   just lint-md-docker docs/reference/cli.md   one file
#
# PACKAGE is the pinned markdownlint-cli2, passed in by the justfile so the
# version lives in one place there (the `markdownlint` variable). ARGS go to
# markdownlint-cli2 unchanged; with none it reads .markdownlint-cli2.jsonc and
# lints what that globs, the same as `just lint-md` and the markdown job.
#
# Why it exists: on 2026-12-05 Homebrew's node broke (its simdutf no longer
# matched what node was linked against), so `npx` failed before markdownlint
# started and the only check left was CI. Twice that day a table that had
# outgrown its padding (MD060) reached main and failed the Markdown job.
#
# The checkout is mounted read-only: markdownlint only reads, and a container
# running as root must not leave root-owned files in the tree.
set -euo pipefail

if [ $# -lt 1 ]; then
  sed -n '2,/^set -euo/p' "$0" | sed '$d' | sed 's/^# \{0,1\}//' >&2
  exit 2
fi
package=$1
shift

command -v docker >/dev/null || { echo "docker is not installed" >&2; exit 1; }
docker info >/dev/null 2>&1 || { echo "docker is not running" >&2; exit 1; }

repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
exec docker run --rm \
  -v "$repo":/repo:ro -w /repo \
  -e NPM_CONFIG_UPDATE_NOTIFIER=false -e NPM_CONFIG_LOGLEVEL=error \
  node:22-slim npx --yes "$package" "$@"
