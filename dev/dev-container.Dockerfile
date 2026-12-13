# syntax=docker/dockerfile:1
# A server with systemd to try main, a branch, a commit or a pull request on by hand, next
# to the local TeamSpeak servers: `just dev-container [ref]`. Not published.
# The sources come from the ref (the justfile unpacks them), this file from the checkout.

FROM rust:1-trixie AS build
RUN apt-get update \
    && apt-get install -y --no-install-recommends cmake \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY . .
# `tsmusic --version` names the commit.
ARG TSMUSIC_BUILD_VERSION
# The caches stay between builds, another ref rebuilds the crates that changed and the
# bot itself. The target cache is not shared with dev/bot.Dockerfile.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,id=tsmusic-dev-container-target,target=/src/target \
    cargo build --release --locked \
    && cp target/release/tsmusic /tsmusic

# Like a fresh server: setup installs what the bot needs, the image brings only systemd,
# sudo and an editor for `tsmusic secrets edit`.
FROM debian:trixie
ENV container=docker
RUN apt-get update \
    && apt-get install -y --no-install-recommends systemd systemd-sysv dbus sudo vim-tiny \
    && rm -rf /var/lib/apt/lists/*
# A container loads no kernel modules and has no console to log in on, the failed units
# would mark the system degraded.
RUN systemctl mask systemd-modules-load.service getty@tty1.service
# Docker makes the mounts private, a real system has them shared. systemd sets up the
# credentials of a unit in a namespace of its own, with a private /run they would stay
# there and encrypted secrets would never reach the bot.
COPY <<'UNIT' /etc/systemd/system/shared-mounts.service
[Unit]
Description=Share the mounts as on a real system
DefaultDependencies=no
Before=sysinit.target

[Service]
Type=oneshot
ExecStart=/usr/bin/mount --make-rshared /

[Install]
WantedBy=sysinit.target
UNIT
RUN systemctl enable shared-mounts.service
# Not in /usr/local/bin: installing the bot there is part of what setup does.
COPY --from=build /tsmusic /opt/tsmusic/tsmusic
# systemd stops on this signal, not on SIGTERM.
STOPSIGNAL SIGRTMIN+3
CMD ["/sbin/init"]
