# syntax=docker/dockerfile:1
# The bot for the system tests, built by `just system-test` from a binary built on the host
# first, so Rust is not compiled in Docker. The base must have a glibc no older than the one
# the binary was linked with, trixie like the dev container. Not published.

FROM debian:trixie-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ffmpeg \
    && rm -rf /var/lib/apt/lists/*
# The bot checks yt-dlp and deno at start. The system tests play local files only, so
# these answer `--version` and refuse anything else.
COPY --chmod=755 <<'SCRIPT' /usr/local/bin/yt-dlp
#!/bin/sh
[ "$1" = --version ] && echo 2026.12.01 && exit 0
echo "no yt-dlp in the system tests" >&2
exit 1
SCRIPT
COPY --chmod=755 <<'SCRIPT' /usr/local/bin/deno
#!/bin/sh
[ "$1" = --version ] && echo "deno 2.5.0" && exit 0
echo "no deno in the system tests" >&2
exit 1
SCRIPT
RUN useradd --system --home-dir /bot tsmusic \
    && mkdir -p /bot/state /bot/music \
    && chown tsmusic:tsmusic /bot/state
# The songs of the local source, sine tones long enough to still play when a test checks.
RUN ffmpeg -loglevel error -f lavfi -i sine=frequency=440:duration=60 /bot/music/tone.flac \
    && ffmpeg -loglevel error -f lavfi -i sine=frequency=880:duration=60 /bot/music/beep.flac
COPY tsmusic /usr/local/bin/tsmusic
USER tsmusic
WORKDIR /bot
# The harness copies in /bot/config.toml before the start.
ENTRYPOINT ["tsmusic", "--config", "/bot/config.toml", "run"]
