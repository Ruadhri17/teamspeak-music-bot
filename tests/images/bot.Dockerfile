# The bot for the system tests, built by `just system-test` from a binary built on the host
# first, so Rust is not compiled in Docker. The base is the Debian the binary is built on:
# it needs a glibc no older than the one it was linked with. Not published.

FROM debian:trixie-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ffmpeg \
    && rm -rf /var/lib/apt/lists/*
# The bot checks yt-dlp and deno at start. The system tests play local files only, so
# these answer `--version` and refuse anything else.
RUN printf '#!/bin/sh\n[ "$1" = --version ] && echo 2026.12.01 && exit 0\necho "no yt-dlp in the system tests" >&2\nexit 1\n' >/usr/local/bin/yt-dlp \
    && printf '#!/bin/sh\n[ "$1" = --version ] && echo "deno 2.5.0" && exit 0\necho "no deno in the system tests" >&2\nexit 1\n' >/usr/local/bin/deno \
    && chmod +x /usr/local/bin/yt-dlp /usr/local/bin/deno
RUN useradd --system --home-dir /bot tsmusic \
    && mkdir -p /bot/state \
    && chown tsmusic:tsmusic /bot/state
COPY tsmusic /usr/local/bin/tsmusic
USER tsmusic
WORKDIR /bot
# The harness copies in /bot/config.toml before the start.
ENTRYPOINT ["tsmusic", "--config", "/bot/config.toml", "run"]
