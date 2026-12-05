# Every command this repository has: building it, checking it, running the
# playground, and making the recordings. The cargo lines had been retyped from
# memory all week, with the nice level and the job count remembered differently
# each time, which is the shape of a thing that wants a recipe.
#
# The ci-mirroring recipes run the same commands .github/workflows/ci.yml runs,
# in the same order, so a green `just ci` means the workflow's *steps* are
# right. It says nothing about the *runner*. That gap is not theoretical here:
# CI installs tmux 3.4 and this laptop has 3.7c, and a bare `-t 0` target means
# a session to one and a window index to the other, so a test passed locally
# and failed on CI for two pushes. The act-* recipes run the real workflow in
# the real runner image and are the only local check that covers it.
#
# One more that `just ci` catches and a bare `cargo test` does not: cargo stops
# at the first test binary that fails, so two red unit tests hid the whole e2e
# suite, which hid the whole socket suite. Three separate failures sat behind
# one while every local run reported green. `test` passes --no-fail-fast for
# that reason and not as a preference.

# ORDER: `default` first, then every recipe alphabetically. Component-first
# names - act-*, demo-*, playground-* - so related recipes sort into a block
# without a header claiming a grouping that sorting would scatter.

# `just --list` prints only the LAST line of a recipe's comment block, so each
# one below ends with a one-line summary and keeps its reasoning above a blank
# line. Write a four-line explanation with no summary and the recipe list
# advertises itself as "cover it."

set shell := ["bash", "-uc"]

# The markdownlint-cli2 that lint-md and lint-md-docker run, the version
# .github/workflows/markdown.yml pins.
markdownlint := "markdownlint-cli2@0.23.0"

# Pinned above the alphabetical run, not sorted into it: a bare `just` runs
# whichever recipe comes FIRST, and sorting this one into place would put
# `act-ci` there and make the no-argument command spin up Docker.

# Show the recipe list.
default:
    @just --list

# The act-* recipes need Docker running. Get the runner image with
# `just act-refresh` before the first run; they will not fetch it for you.
#
# --pull=false on every one of them. act defaults to forcePull=true, so each
# run re-checks the runner image against the registry before doing any work,
# which is a needless round trip before every pre-push check.
#
# The cost is that the local image never ages out on its own, so it can drift
# from what GitHub runs, which is the drift act is here to catch. Refresh
# deliberately, not never.
#
# -P names the runner image on every recipe. act asks for it interactively the
# first time on a machine that has no actrc, and a non-interactive caller gets
# `level=fatal msg=EOF` instead of a question, which reads like a network
# failure. Naming it here means these recipes depend on nothing outside the
# repository but the image itself.
#
# Both runner labels, because act skips a job whose platform it cannot map and
# skips a matrix job whole. With only ubuntu-latest named, these recipes ran
# rustfmt and rustdoc and silently dropped clippy and the tests.

# ci.yml, every job, in containers.
act-ci:
    act --pull=false -P ubuntu-latest=catthehacker/ubuntu:act-latest -P macos-latest=catthehacker/ubuntu:act-latest -W .github/workflows/ci.yml push

# The slow one: a cold cargo build with no cache, plus tmux installed into the
# container before anything runs.

# ci.yml, the tests job: every OS and pinned tmux leg.
act-check:
    act --pull=false -P ubuntu-latest=catthehacker/ubuntu:act-latest -P macos-latest=catthehacker/ubuntu:act-latest -W .github/workflows/ci.yml push -j tests

# ci.yml, the rustdoc job.
act-docs:
    act --pull=false -P ubuntu-latest=catthehacker/ubuntu:act-latest -P macos-latest=catthehacker/ubuntu:act-latest -W .github/workflows/ci.yml push -j docs

# ci.yml, the rustfmt job. Seconds, and the one worth running first.
act-format:
    act --pull=false -P ubuntu-latest=catthehacker/ubuntu:act-latest -P macos-latest=catthehacker/ubuntu:act-latest -W .github/workflows/ci.yml push -j format

# What would run, without running it.
act-list:
    act --pull=false -P ubuntu-latest=catthehacker/ubuntu:act-latest -P macos-latest=catthehacker/ubuntu:act-latest -W .github/workflows/ci.yml push --list

# Needed once before the first local run, and worth re-running when GitHub's
# runners have moved - otherwise the act-* recipes keep using whatever was
# pulled last. Pulls directly rather than through act, so a stuck credential
# helper shows up as a hung `docker pull` rather than a silent act.

# Fetch or refresh the runner image the act-* recipes use.
act-refresh:
    docker pull catthehacker/ubuntu:act-latest

# nice -n 15 and four jobs on everything that compiles, because a full build
# otherwise saturates every core on a machine somebody is working on.

# The release binary.
build:
    nice -n 15 cargo build --release -j 4

# schema/link_capnp.rs is generated from schema/link.capnp and committed, so
# no build needs the capnp tool. These two need it (brew install capnp) and
# install the Rust plugin into target/capnpc on first use; the script says why.

# Regenerate the link's Rust from its schema, after editing schema/link.capnp.
capnp:
    ./scripts/capnp.sh

# Fail when schema/link_capnp.rs is stale against the schema; skipped without capnp.
capnp-check:
    ./scripts/capnp.sh --check

# review-marks first: it takes a second, and a tree with a question still in
# it is not one worth compiling.

# Everything ci.yml runs, native.
ci: review-marks private-names capnp-check fmt-check lint lint-md test-matrix doc
    @echo "review marks, private names, capnp, rustfmt, clippy, tests and rustdoc all passed"

# Throw away the build output.
clean:
    cargo clean

# Both arms, from inside a real tmux: a key is pressed, the popup opens, and
# the clock runs until the first row of results reaches the client. The before
# arm is the actual zsh, read out of $OLD_BAR_REPO at the commit that replaced it,
# so this needs the author's machine; elsewhere it measures the new arm alone
# and says so.

# Every benchmark, both arms.
bench WHAT="all":
    ./scripts/bench.sh {{WHAT}}

# What the status bar costs per second.
bench-bar:
    ./scripts/bench.sh bar

# Keypress to first row, and CPU per press.
bench-pickers:
    ./scripts/bench.sh pickers

# Render every popup surface in a seeded sandbox tmux: .ansi, .txt and, with agg installed, .png.
surfaces OUT="target/surfaces" *SURFACES: build
    ./scripts/capture-surfaces.sh {{OUT}} "$PWD/target/release/tmux-companion" {{SURFACES}}
    if command -v agg >/dev/null; then ./scripts/surface-png.sh {{OUT}}; fi

# Pickers phase by phase and the daemon's idle cost, under N busy loops each:
# `just bench-capped 0 32`. Isolated from the live tmux server and daemon.
bench-capped *LOADS: build
    ./scripts/bench-capped.sh {{LOADS}}

# A git revision against the working tree, alternated: `just bench-ab HEAD~1 0 32`.
bench-ab REV *LOADS:
    ./scripts/bench-ab.sh {{REV}} {{LOADS}}

# Builds and benchmarks on HOST over ssh, nothing here: env and usage in the script.
# bench-capped on another machine, fetched back: `just bench-remote HOST HEAD 0 4 8`.
bench-remote HOST *ARGS:
    ./scripts/bench-remote.sh {{HOST}} {{ARGS}}

# A static Linux binary of this checkout, cross-built here: `just build-linux`.
build-linux TARGET="x86_64-unknown-linux-musl":
    ./scripts/build-linux.sh {{TARGET}}

# Clippy for Linux, cross-checked here: `just lint-linux`. The glibc target
# because CI lints on glibc; musl's libc marks time_t deprecated.
lint-linux TARGET="x86_64-unknown-linux-gnu":
    ./scripts/build-linux.sh {{TARGET}} --lint

# This checkout built for Linux and put on a host: `just push-host ssh vm`.
push-host +HOST_CMD:
    ./scripts/push-host.sh "$(./scripts/build-linux.sh)" {{HOST_CMD}}

# Daemon CPU per request, today's binary only.
bench-segments:
    ./scripts/bench.sh segments

# Did the reel show what it claims, and is anything in it unpublishable?
demo-cast-check CAST="demo/recordings/usage.cast":
    ./demo/check-cast.py {{CAST}}

# Named chapters, for working on one without a four minute wait.
demo-chapters +CHAPTERS:
    ./demo/record-demo.sh {{CHAPTERS}}

# Render the README loop from gif.cast.
demo-gif:
    ./demo/make-gif.sh

# Times come from replaying the cast rather than the driver's clock, because
# the driver starts before asciinema does and waits for a client. `--print`
# gives the list asciinema.org's Markers box takes, which is seconds with one
# decimal and not mm:ss.

# A marker per chapter of a cast.
demo-markers CAST="demo/recordings/usage.cast" *ARGS:
    ./demo/add-markers.py {{CAST}} {{ARGS}}

# demo/ is gitignored, so this and the other demo-* recipes only work in a
# checkout that has it.

# Record a reel: usage or gif.
demo-record REEL="usage":
    ./demo/record-demo.sh --reel {{REEL}}

# The ubuntu job's conditions, here: tmux 3.4 and four cores in a throwaway
# container, in a loop. A laptop with sixteen cores cannot lose the races a
# four-core runner loses, so a test that fails only on CI needs this rather
# than another twenty local reruns. `just repro-ci 30 0-15 16` is act's shape
# instead: every core, sixteen test threads.

# Run the suite under CI's conditions, repeatedly.
repro-ci RUNS="12" CPUS="0-3" THREADS="":
    RUNS={{RUNS}} CPUS={{CPUS}} THREADS={{THREADS}} ./scripts/repro-ci.sh

# A marker is a question left in a file for the owner, in the comment syntax
# of that file, and a tree that still holds one has a hole in it. This lists
# every one and fails. `ci` runs it first and release.yml's gate runs it too,
# so a question cannot ship by being forgotten.

# Fail on any review marker still in the tree.
review-marks:
    ./scripts/check-review-marks.sh

# The names live outside the repository; see the script.
# Fail on a private setup's names in the tree, or in RANGE's additions and messages.
private-names RANGE="":
    ./scripts/check-private-names.sh {{RANGE}}

# Point git at .githooks, whose pre-push runs private-names on what it sends.
hooks:
    git config core.hooksPath .githooks

# rustdoc is a CI job of its own and fails on a broken intra-doc link, which is
# what a rename leaves behind. Neither clippy nor the tests cover it.

# Build the docs, the way the docs job does.
doc:
    RUSTDOCFLAGS='-D warnings' nice -n 15 cargo doc --no-deps -j 4
    nice -n 15 cargo test --doc -j 4

# Format everything.
fmt:
    cargo fmt --all

# Fail if anything is unformatted, the way the format job does.
fmt-check:
    cargo fmt --all --check

# The script builds under the same nice level and job count as `build`, and
# takes JOBS to change the count. No --force: a source build always installs,
# because a fresh build is never the binary already on PATH. The restart is
# the half people forget: a client talks to whatever daemon is listening, and
# until told to go that daemon is the old binary, so `gst` keeps answering
# from the build before this one. `tmux-companion restart` also fails loudly
# on a config the new binary refuses, which pkill would have hidden.

# Build, install to PREFIX, and move the daemon onto the new binary.
install:
    ./scripts/install.sh --build && tmux-companion restart

# Clippy with -D warnings, the way the check job does.
lint:
    nice -n 15 cargo clippy --all-targets -j 4 -- -D warnings

# markdownlint over every Markdown file, the way the markdown job does. The
# version is the one markdown.yml pins; .markdownlint.jsonc has the rules.
lint-md:
    npx --yes {{markdownlint}}

# lint-md in a node container, for when the machine's own node is broken.
# Arguments go to markdownlint-cli2; none lints what lint-md does.
lint-md-docker *args:
    ./scripts/lint-md-docker.sh {{markdownlint}} {{args}}

# Regenerate src/presets/nf-md-names.tsv, the glyph names the branch-prefix
# lookup searches, from one Nerd Fonts release: VERSION and the sha256 of its
# glyphnames.json, or neither for the pinned one.
nerdfont-names *ARGS:
    ./scripts/nerdfont-names.sh {{ARGS}}

# Read the manual page as it will ship.
man:
    man ./docs/tmux-companion.1

# Build if needed, then run the guided tour container.
playground:
    ./scripts/playground.sh

# The playground's accessibility walkthrough instead of the tour; MODE=on
# switches the accessibility settings on.
playground-a11y MODE="":
    ./scripts/playground.sh a11y {{MODE}}

# Build the playground image.
playground-build:
    ./scripts/playground.sh build

# Check the image is what the tour claims.
playground-smoke:
    ./scripts/playground.sh smoke

# smoke checks what the image holds and can't press a key; this attaches a
# client inside the container and drives the pickers the tour uses, once with
# the hardening flags and once without. It paces keys with sleeps, so it's a
# check to run before a release, not in CI.
# Drive the playground with real keys, hardened and plain.
playground-tourpass:
    ./scripts/playground.sh tourpass

# The skill and the binary are released separately, on separate tag namespaces,
# because SKILL.md changes on its own schedule and a version that moved with
# every cargo release would stop meaning anything. This is the check for the
# case that actually goes wrong: the skill edited months ago and never tagged,
# so nobody who installed the plugin has the edit.

# Has the skill changed since its last tag?
plugin-check:
    ./scripts/release-plugin.sh check

# Needs Node 22 or later and mandoc; docs/ is read at whatever is checked out.
# The documentation site with live reload, at http://localhost:4321.
docs-dev:
    cd site && npm ci && npm run dev

# The documentation site built into site/dist, the way docs.yml builds it.
docs-build:
    cd site && npm ci && npm run build

# One version's CHANGELOG.md section; `--details 0.8.0` is what the release
# notes print, each part collapsed. The release gate fails a tag that has none.
changelog-section *ARGS:
    ./scripts/changelog-section.sh {{ARGS}}

# Needs `gh`, authenticated, and makes about thirty API calls. Non-zero on a
# plugin that is archived or gone, which is what makes it a gate: the docs
# credit these plugins and tell people to install them, and a dead one has to
# be said to be dead before the skill that names it ships again. Staleness
# alone is reported and does not fail.

# Are the third-party plugins the docs credit still alive?
plugin-links:
    ./scripts/check-plugin-links.sh --quiet

# Bump both manifests, validate, commit, tag and push the skill.
plugin-release VERSION *ARGS: plugin-links
    ./scripts/release-plugin.sh {{VERSION}} {{ARGS}}

# The hook installing cleanly says nothing about whether it works. zsh redraws
# the prompt line after precmd and takes the mark with it, so this was broken
# on the author's own shell for months while every byte was printed correctly.
# Only driving a real tmux and watching the cursor catches it.

# Merge pull requests on green, one at a time, after `@dependabot rebase`:
# each waits for its head to move, gets another rebase if merging the one
# before it caused a conflict, and is squash-merged only when every check on
# its head passed. A red check stops it and leaves that pull request open.

# Squash-merge pull requests once every check on their head passed.
pr-merge-on-green +PRS:
    ./scripts/pr-merge-on-green.sh {{PRS}}

# Does shell-init give tmux prompts it can actually jump between?
prompt-marks *SHELLS:
    ./scripts/check-prompt-marks.sh {{SHELLS}}

# Lists by default and kills nothing: the live daemon and a test run in
# progress look alike from the outside, and a reaper that guesses wrong takes
# the status bar down with it. Pass --force once the list is the list you
# expected. `just reap -- --force --sweep-files` also removes the socket files
# an interrupted suite leaves under /tmp.

# Kill the daemons nothing can reach any more.
reap *ARGS:
    ./scripts/reap-daemons.sh {{ARGS}}

# The same for tmux: servers tests and spikes started with `-L` and left
# running. Lists by default; `just reap-tmux --force --sweep-files` stops them
# and deletes the socket files nothing answers on. Never touches the default
# socket or the one $TMUX names.

# Stop the `tmux -L` servers tests and spikes left behind.
reap-tmux *ARGS:
    ./scripts/reap-tmux-servers.sh {{ARGS}}

# --no-fail-fast is not a preference. See the note at the top of this file.

# The reap afterwards is not tidiness. The suite gives every test binary its
# own daemon on its own socket, and an interrupted run leaves that daemon
# behind with nothing to stop it; they accumulate one per run. --min-age keeps
# the reaper off a suite running in another terminal.

# A throwaway tmux server and daemon for trying something by hand: HOME, XDG,
# TMUX_TMPDIR and TMUX_COMPANION_SOCK all inside one directory, TMUX unset,
# and both torn down on the way out. Anything run by hand against a debug
# build goes through this; scripts/sandbox-tmux.sh says what leaked before.

# A shell, or a command, in a sandbox: `just sandbox bash -c '...'`.
[positional-arguments]
sandbox *CMD:
    ./scripts/sandbox-tmux.sh "$@"

# Every test, including the ones a failure would otherwise hide.
test:
    #!/usr/bin/env bash
    set -uo pipefail
    # On the way out however it goes, which is the point: the runs that leak a
    # daemon are the ones that failed or were interrupted, and a cleanup line
    # after the cargo line would be the one line those runs never reach.
    trap './scripts/reap-daemons.sh --force --sweep-files --quiet || true' EXIT INT TERM
    nice -n 15 cargo test -j 4 --all-targets --no-fail-fast

# The slow half of `test`: the four integration binaries. Each starts daemons
# of its own and e2e drives a real tmux, so the reap trap comes with it.
#
# TC_SKIP_E2E=1 makes tests/e2e.rs skip its tmux-driving tests, announced on
# one line, for a `cargo test` on a machine with no tmux or no three seconds
# to spare (two of those tests sleep that long on purpose). A whole-file
# switch rather than #[ignore] on the two, because one thing to remember is
# what gets remembered. CI ignores the switch: with CI set, a test that would
# skip fails instead, which is the only way the suite going quiet gets seen.

# The integration suites: e2e, socket_round_trip, config_file, remote.
test-e2e:
    #!/usr/bin/env bash
    set -uo pipefail
    trap './scripts/reap-daemons.sh --force --sweep-files --quiet || true' EXIT INT TERM
    nice -n 15 cargo test -j 4 --no-fail-fast --test e2e --test socket_round_trip --test config_file --test remote

# The loop while fixing one behaviour: the integration tests whose names hold
# FILTER, reaped on the way out like `test-e2e`, on one pinned tmux when
# VERSION is given and on whatever tmux is on PATH when it isn't. A bare
# `cargo test --test e2e -- name` leaks a daemon when it fails and runs one
# suite; this runs all four, so a name in `remote.rs` is found too.

# Integration tests matching a name: `just test-match grouped 3.4`.
test-match FILTER VERSION="":
    #!/usr/bin/env bash
    set -uo pipefail
    if [ -n "{{VERSION}}" ]; then
      bin=$(./scripts/tmux-build.sh "{{VERSION}}") || exit 1
      export PATH="$bin:$PATH"
      [ "$(tmux -V)" = "tmux {{VERSION}}" ] || { echo "PATH gives $(tmux -V), not {{VERSION}}" >&2; exit 1; }
    fi
    echo "== $(tmux -V)"
    trap './scripts/reap-daemons.sh --force --sweep-files --quiet || true' EXIT INT TERM
    nice -n 15 cargo test -j 4 --no-fail-fast --test e2e --test socket_round_trip --test config_file --test remote -- "{{FILTER}}"

# Every test on every tmux CI tests, one after another, each built once from
# its pinned tarball by scripts/tmux-build.sh: the same legs as ci.yml's tests
# job, which is why `ci` runs this rather than `test` on whatever tmux is
# installed. On 2026-10-06 the laptop's 3.7c passed what CI's 3.4 failed three
# attempts running; a version difference is meant to fail here first.

# Every test on every pinned tmux: 3.4, 3.5a, 3.7c.
test-matrix:
    #!/usr/bin/env bash
    set -uo pipefail
    status=0
    for v in $(./scripts/tmux-build.sh --versions); do
      echo "== tmux $v"
      just test-tmux "$v" || status=1
    done
    exit $status

# Flakes are races a fast machine never loses: this crowds the suites with
# twice as many test threads as cores, runs them RUNS times on one pinned tmux,
# and names every test that failed with a count. scripts/stress-e2e.sh says why.

# The integration suites RUNS times under load, failures counted per test.
test-stress RUNS="5" VERSION="3.7c":
    ./scripts/stress-e2e.sh {{RUNS}} {{VERSION}}

# One pinned tmux first on PATH, for the suite and for every tmux the binary
# it starts runs. `tmux -V` is checked before anything runs, so a stale PATH
# cannot quietly test the wrong one.

# Every test on one pinned tmux, e.g. `just test-tmux 3.4`.
test-tmux VERSION:
    #!/usr/bin/env bash
    set -uo pipefail
    bin=$(./scripts/tmux-build.sh "{{VERSION}}") || exit 1
    export PATH="$bin:$PATH"
    [ "$(tmux -V)" = "tmux {{VERSION}}" ] || { echo "PATH gives $(tmux -V), not {{VERSION}}" >&2; exit 1; }
    trap './scripts/reap-daemons.sh --force --sweep-files --quiet || true' EXIT INT TERM
    nice -n 15 cargo test -j 4 --all-targets --no-fail-fast

# The fast half: no tmux, no daemon, no socket, so nothing to reap. This is
# the loop to sit in while editing; `test` is the one to run before pushing.

# Unit tests only: the library and the binary.
test-unit:
    nice -n 15 cargo test -j 4 --no-fail-fast --lib --bins

# Build an exact tmux from its pinned release tarball into the cache, once.
tmux-build VERSION:
    @./scripts/tmux-build.sh "{{VERSION}}"

# A green run is not a quiet one. Four actions sat on Node 20 for weeks with
# every run reporting success, because the warning lives in the annotations
# block that `gh run view` does not print. This waits, then prints both.
#
# It stops rather than hangs when a job is parked on an environment approval,
# which is what release.yml's publish job does on purpose.

# Wait for a workflow run and print its jobs and annotations.
watch-run RUN="":
    ./scripts/watch-run.sh {{RUN}}
