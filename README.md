# TeamSpeak music bot

[![CI](https://github.com/Ruadhri17/teamspeak-music-bot/actions/workflows/ci.yml/badge.svg)](https://github.com/Ruadhri17/teamspeak-music-bot/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](#license)

An open source music bot for TeamSpeak, written in Rust. It joins a channel as a regular client and plays music, controlled from the channel chat. It is one small binary that keeps the audio steady even on a modest VPS.

## Features

- **[Sources](docs/sources.md):** YouTube and YouTube Music, SoundCloud, Twitch, internet radio (also stations found by name) and local files, by link or by search.
- **Queue:** pause, skip, jump, remove songs, and `!search` to pick from a few results.
- **Sound:** the Opus Music codec, 96 kb/s by default, and a volume change is heard at once.
- **[More bots](docs/fleet.md):** up to 20 in one service. `!summon` sent to a busy bot brings a free one.
- **[Events](docs/config.md#events):** on connecting, idling, being alone, users arriving or a song starting, the bot can set the volume, send a message, play a sound, move, or change its nickname or description.
- **Permissions:** admins and blocked users by TeamSpeak server group.
- **A quiet chat:** the bot answers errors and questions, not every command.
- **Settings from the chat:** admins change them with `!config`, most without a restart. A wrong key or value stops the bot at start and names the line.
- **Installer:** `tsmusic setup` installs the dependencies, writes the config and sets up a hardened systemd service. `tsmusic update` moves to a new release.

## Requirements

| | |
| --- | --- |
| **System** | Linux on x86_64 or aarch64, glibc 2.35 or newer |
| **Runtime dependencies** | ffmpeg 6.0 or newer, yt-dlp with Python 3.11 or newer, deno. Setup installs them |
| **Service** | systemd, optionally with the secrets encrypted by systemd credentials (systemd 250 or newer). Without systemd the bot runs in the foreground |
| **TeamSpeak server** | TeamSpeak 3 or TeamSpeak 6 (tested with the 6.0 beta server); users may connect with TeamSpeak 3 or 6 clients. The bot's server group (one group for all bots) needs `b_client_modify_own_description` to set its description, and should be permanent (`b_group_is_permanent`), or the bot loses it on every reconnect |

## Quick install

```sh
curl -fsSL https://raw.githubusercontent.com/Ruadhri17/teamspeak-music-bot/main/install.sh | sh
sudo systemctl enable --now tsmusic
```

The script downloads the latest release, checks its SHA-256 sum and starts `tsmusic setup`, which asks for the server and the passwords and sets up the service. See [docs/install.md](docs/install.md) for the details and the first steps on the server.

## Documentation

- [Installing the bot](docs/install.md): setup, the service, updating, troubleshooting
- [Controlling the bot](docs/commands.md): every chat command, for the users of your server
- [What the bot plays](docs/sources.md): the links and searches of each service, and what the bot refuses
- [Configuring the bot](docs/config.md): every setting, the events and their placeholders
- [Running more bots](docs/fleet.md): free and parked bots, each bot's own settings
- [YouTube on a server](docs/youtube.md): a proxy or cookies when YouTube blocks the server, and age-restricted videos
- [Releasing a version](docs/release.md): for maintainers

## Contributing

1. Fork the repository and create a branch.
2. Run `just deps` once to install the build and test tools.
3. Make the change, with tests where it makes sense, and run `just check` (format, lints, tests, cargo-deny). `just system-test` runs the bot against real TeamSpeak 3 and 6 servers and needs Docker.
4. Open a pull request to `main` and follow its template.

Commit messages follow [Conventional Commits](https://www.conventionalcommits.org/) (`feat:`, `fix:`, `docs:` ...). AI tools are fine as long as you understand and have tested the change.

Feature ideas and bug reports go to [issues](https://github.com/Ruadhri17/teamspeak-music-bot/issues/new/choose). Report security problems privately, see [SECURITY.md](SECURITY.md).

## Acknowledgements

Thanks to the [ReSpeak](https://github.com/ReSpeak) team for [tsclientlib](https://github.com/ReSpeak/tsclientlib), the TeamSpeak client library in Rust that the bot connects with. Without it the bot would not exist.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
