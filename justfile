# Project tasks. `just` lists them, `just <name>` runs one.

compose := "docker compose -f dev/docker-compose.yml"
# Keep in step with the deny job in .github/workflows/ci.yml.
deny_version := "0.22.1"
# cargo-nextest runs the system tests. Keep in step with the system job in
# .github/workflows/ci.yml.
nextest_version := "0.9.152"
# Keep in step with the licenses job in .github/workflows/build.yml.
about_version := "0.9.3"

# List all tasks
default:
    @just --list

# Format check, lints, tests and cargo-deny. Run before every commit.
check:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets -- -D warnings
    cargo test
    cargo deny --workspace check

# A C compiler and cmake build the bundled opus, ffmpeg runs in the tests. At the end
# `tsmusic setup --tools-only` installs the missing yt-dlp and deno, without the service.
# Install the tools for working on the bot, asks for sudo
deps:
    #!/usr/bin/env sh
    set -eu
    if command -v apt-get >/dev/null; then
        sudo apt-get update -q
        sudo apt-get install -y -q build-essential cmake ffmpeg python3 curl
    elif command -v dnf >/dev/null; then
        sudo dnf install -y gcc gcc-c++ make cmake ffmpeg-free python3 curl
    elif command -v pacman >/dev/null; then
        sudo pacman -S --needed --noconfirm base-devel cmake ffmpeg python curl
    else
        echo "no apt-get, dnf or pacman found, install a C compiler, cmake, ffmpeg, python3 and curl yourself" >&2
        exit 1
    fi
    rustup component add rustfmt clippy
    cargo install --locked cargo-deny@{{deny_version}}
    cargo install --locked cargo-nextest@{{nextest_version}}
    cargo install --locked --features cli cargo-about@{{about_version}}
    cargo build
    sudo ./target/debug/tsmusic setup --tools-only --yes

# Known vulnerabilities, licenses and sources of the dependencies, see deny.toml
deny:
    cargo deny --workspace check

# Notices of the crates built into the binary, as published with a release, see about.toml
licenses:
    cargo about generate --locked --fail about.hbs -o THIRD_PARTY_LICENSES.txt

# Format all code
fmt:
    cargo fmt --all

# Run tests, e.g. `just test config::`
test *filter:
    cargo test {{filter}}

# The bot is built on the host and copied into the image, see tests/images/bot.Dockerfile.
# The image has a tag of its own for each run, so runs from other trees at the same time
# keep their own bot. With TESTCONTAINERS_COMMAND=keep the containers stay for a look afterwards.
# System tests: the bot against fresh TeamSpeak 3 and 6 servers in Docker, e.g. `just system-test ping`
[positional-arguments]
system-test *args:
    #!/usr/bin/env bash
    set -euo pipefail
    # Containers and networks of a run stopped halfway, whose test process is gone, named
    # tsmusic-test-<pid>-... The containers first, a network in use cannot go. Another run
    # may remove the same ones at the same time, `-f` takes the ones already gone.
    alive() { local pid=${1#tsmusic-test-}; [ -d "/proc/${pid%%-*}" ]; }
    for name in $(docker ps -a --filter name=^tsmusic-test- --format '{{{{.Names}}'); do
        alive "$name" || docker rm -f "$name" >/dev/null
    done
    for name in $(docker network ls --filter name=^tsmusic-test- --format '{{{{.Name}}'); do
        alive "$name" || docker network rm -f "$name" >/dev/null
    done
    cargo build --locked
    target=$(cargo metadata --format-version 1 --no-deps | sed -E 's/.*"target_directory":"([^"]*)".*/\1/')
    context=$(mktemp -d)
    export TSMUSIC_TEST_IMAGE="tsmusic-test-bot:run-$$"
    trap 'rm -rf "$context"; docker image rm "$TSMUSIC_TEST_IMAGE" >/dev/null 2>&1 || true' EXIT
    cp "$target/debug/tsmusic" "$context/"
    if ! docker build -f tests/images/bot.Dockerfile -t "$TSMUSIC_TEST_IMAGE" "$context" >"$context/build.log" 2>&1; then
        cat "$context/build.log" >&2
        exit 1
    fi
    cargo nextest run --locked -p system-tests --profile system "$@"

# Create config.toml in the repo root from the template, an existing one is kept
init:
    test -e config.toml || cp config.example.toml config.toml

# Run the bot with config.toml from the repo root, e.g. `just run --log-level debug`
run *args:
    cargo run -- run -c config.toml {{args}}

# Build and start the bot in Docker next to the local server, with dev/bot/config.toml
bot-up:
    {{compose}} --profile bot up -d --build ts3 bot

# Stop the bot in Docker, the server keeps running
bot-down:
    {{compose}} --profile bot stop bot

# The code runs as root in a privileged container: only for code you trust.
# Build the bot on a fresh server with systemd: the working tree, or a pull request, branch or commit, e.g. `just dev-container 53`
dev-container ref="":
    #!/usr/bin/env bash
    set -euo pipefail
    ref={{ quote(ref) }}
    if [[ -z "$ref" ]]; then
        # The uncommitted changes too, a new file only once `git add` has seen it.
        # stash create makes a commit of them and leaves the working tree as it is.
        ref="the working tree"
        short=$(git rev-parse --short HEAD)
        commit=$(git stash create)
        if [[ -n "$commit" ]]; then
            build="g$short.dirty"
        else
            commit=$(git rev-parse HEAD)
            build="g$short"
        fi
    else
        git fetch -q origin || echo "cannot fetch from origin, using what is here" >&2
        # Up to 6 digits is a pull request, a short commit hash has 7 characters.
        if [[ "$ref" =~ ^[0-9]{1,6}$ ]]; then
            git fetch -q origin "pull/$ref/head"
            commit=$(git rev-parse FETCH_HEAD)
        else
            # A branch from origin first, the local one is often behind.
            commit=$(git rev-parse --verify -q "origin/$ref^{commit}" || git rev-parse --verify "$ref^{commit}")
        fi
        short=$(git rev-parse --short "$commit")
        build="g$short"
    fi
    version=$(git show "$commit:Cargo.toml" | sed -n 's/^version = "\(.*\)"$/\1/p' | head -1)
    src="${XDG_CACHE_HOME:-$HOME/.cache}/tsmusic-dev-container"
    rm -rf "$src" && mkdir -p "$src"
    # -m: files dated by the commit could look older than the last build and cargo
    # would keep the binary of another ref.
    git archive "$commit" | tar -x -m -C "$src"
    docker build -f dev/dev-container.Dockerfile -t tsmusic-dev-container \
        --build-arg TSMUSIC_BUILD_VERSION="$version-dev+$build" "$src"
    {{compose}} --profile dev-container up -d --force-recreate dev-container
    echo "$ref ($build) runs in a new tsmusic-dev-container, the TeamSpeak servers are teamspeak.test and teamspeak6.test."
    echo "just dev-container-shell, then: sudo /opt/tsmusic/tsmusic setup"

# A shell in the dev container
dev-container-shell:
    docker exec -it tsmusic-dev-container bash -l

# Stop and remove the dev container, the TeamSpeak servers keep running
dev-container-down:
    {{compose}} --profile dev-container rm -sf dev-container

# Measure CPU, memory and network of the bot while it plays, e.g. `just bench --minutes 30`
bench *args:
    python3 dev/bench.py {{args}}

# Start the local TeamSpeak server
ts-up:
    {{compose}} up -d

# Stop the local TeamSpeak server and the bots in Docker, data stays in the volume
ts-down:
    {{compose}} --profile '*' down

# Follow the local TeamSpeak server logs
ts-logs:
    {{compose}} logs -f ts3

# Start the local TeamSpeak 6 server (beta) next to the TeamSpeak 3 one, at localhost:9988
ts6-up:
    {{compose}} --profile ts6 up -d ts6

# Follow the local TeamSpeak 6 server logs
ts6-logs:
    {{compose}} --profile ts6 logs -f ts6

# Show the server admin token, printed by the server on its first start only
ts-token:
    @{{compose}} logs ts3 | grep -i token || { echo "no token in the logs: the server prints it only on its first start with an empty volume" >&2; exit 1; }

# Show the TeamSpeak 6 server admin token, printed on its first start only
ts6-token:
    @{{compose}} --profile ts6 logs ts6 | grep -i token || { echo "no token in the logs: the server prints it only on its first start with an empty volume" >&2; exit 1; }
