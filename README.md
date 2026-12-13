# TeamSpeak music bot

[![CI](https://github.com/Ruadhri17/teamspeak-music-bot/actions/workflows/ci.yml/badge.svg)](https://github.com/Ruadhri17/teamspeak-music-bot/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](#license)

An open source music bot for TeamSpeak, written in Rust. It joins a channel as a regular client and plays music from YouTube, SoundCloud, Twitch, internet radio or local files, controlled from the channel chat. It is one small binary with no runtime to install, and it keeps the audio steady even on a modest VPS.

## Documentation

- [Installing the bot](docs/install.md): the install script, `tsmusic setup`, the systemd service, troubleshooting
- [Controlling the bot](docs/commands.md): every chat command, for the people on your server
- [YouTube on a server](docs/youtube.md): a proxy or cookies when YouTube blocks the server, and age-restricted videos
- [config.example.toml](config.example.toml): every setting, with its default and what it does
- [Releasing a version](docs/release.md): for maintainers

## Features

- **YouTube:** links to videos, Shorts, live streams and YouTube Music, playlists (up to 500 songs by default) and search phrases (`!play daft punk get lucky`). On a server that YouTube blocks, it plays through a proxy (such as a VPN) or with the cookies of a YouTube account, which also unlock age-restricted videos.
- **SoundCloud:** links to tracks, albums and playlists, short links from the app, and search phrases with `--source soundcloud`. The bot skips tracks offered only as a 30-second preview (Go+) or only encrypted (DRM).
- **Twitch:** the sound of live channels and past broadcasts, by their links.
- **Internet radio:** Icecast and Shoutcast streams by their links, `.pls` and `.m3u` playlists and HLS (`.m3u8`), or stations found by name in TuneIn and Radio Browser with `--source radio`. `!current` shows the song the station plays now. The bot connects only to public addresses.
- **Local files:** audio files from a music directory on the bot's server, by their path.
- **Queue:** pause, resume, skip, the current song, a paged `!queue`, removing songs, clearing everything. Searches run in the background and keep the order of the commands. `!search` lists a few results from YouTube, SoundCloud or radio stations, and `!pick` adds the one you choose.
- **Volume:** a logarithmic scale like most volume controls. A change is heard at once, even mid-song, and the admin may cap the highest volume.
- **Sound quality:** Opus Music at a configurable bitrate, 96 kb/s by default.
- **Channels:** anyone can bring the bot from its home channel by dragging it or with `!summon`. While it plays in a channel, only admins can summon it elsewhere; the server permissions decide who may drag it. It returns home when nothing plays or when it is left alone, and clears the queue there.
- **More bots:** up to 20 bots in one service, each with its own identity and, if wanted, its own nickname, home channel and settings. `!summon` sent to a busy bot brings a free one, and `!bot list` shows which bots are free. Only a set number of free bots wait on the server; the others join when someone takes one.
- **Permissions:** admins and blocked users by TeamSpeak server group, by name or ID.
- **Events:** the bot reacts when it connects or disconnects, when nothing plays, when it is left alone, when people are in its channel, and when a song starts. It can then set the volume, send a message, play a sound, move, and change its description or nickname, e.g. `Now playing: {song}`.
- **A quiet chat:** the bot answers errors and questions, not every command. It points out typos (`did you mean !play?`) and ignores words that are not close to any of its commands.
- **Settings from the chat:** admins list, read and change the configuration with `!config` in a private message, or reload the file after editing it. Most settings apply at once, without a restart.
- **Checked configuration:** a misspelled key or a wrong value stops the bot at start and names the line of the mistake. Passwords live in a separate file, which the bot refuses to read when other users can read it.
- **Installer:** `tsmusic setup` installs ffmpeg, yt-dlp and deno, writes the config from your answers (the server, the passwords, the number of bots), and sets the bot up as a hardened systemd service, optionally with the secrets encrypted by systemd. `tsmusic update` moves it to a new release after the new version has checked the config.

## Requirements

| | |
| --- | --- |
| **System** | Linux on x86_64 or aarch64, glibc 2.35 or newer |
| **Runtime dependencies** | ffmpeg 6.0 or newer, yt-dlp with Python 3.11 or newer, deno. Setup installs them: ffmpeg and Python from apt, dnf or pacman, so the system's packages must be new enough, and yt-dlp and deno from their GitHub releases |
| **Service** | systemd, optionally with the secrets encrypted by systemd credentials (systemd 250 or newer). Without systemd the bot runs in the foreground with `sudo -u tsmusic tsmusic run` |
| **TeamSpeak server** | TeamSpeak 3; people may use TeamSpeak 3 or 6 clients. The bot's server group (one group for all bots) needs `b_client_modify_own_description` to set its description, and should be permanent (`b_group_is_permanent`), or the bot loses it on every reconnect |
| **Sources** | YouTube, SoundCloud, Twitch, internet radio and local files |

## Quick install

```sh
curl -fsSL https://raw.githubusercontent.com/Ruadhri17/teamspeak-music-bot/main/install.sh | sh
```

The script downloads the latest release, checks its SHA-256 sum and starts `tsmusic setup`. Setup asks what to install, creates `/etc/tsmusic/config.toml` and `/etc/tsmusic/secrets.toml` with the server and the passwords, and sets up the service. Then start the bot with `sudo systemctl enable --now tsmusic`. [docs/install.md](docs/install.md) has the details, the options and the first steps on the server.

## Contributing

Contributions are welcome:

1. Fork the repository and create a branch.
2. Run `just deps` once to install what building and testing need.
3. Make the change, with tests where it makes sense, and run `just check` (format, lints, tests, cargo-deny). `just system-test` runs the bot against real TeamSpeak 3 and 6 servers and needs Docker.
4. Open a pull request to `main`. The pull request template lists what to check.

Commit messages follow [Conventional Commits](https://www.conventionalcommits.org/) (`feat:`, `fix:`, `docs:` ...). Using AI tools is fine as long as you understand the change and have tested it yourself.

Ideas for new features and bug reports go to [issues](https://github.com/Ruadhri17/teamspeak-music-bot/issues/new/choose), each with its own template. Report security problems privately instead, see [SECURITY.md](SECURITY.md).

## Acknowledgements

Thanks to the [ReSpeak](https://github.com/ReSpeak) team for [tsclientlib](https://github.com/ReSpeak/tsclientlib), the TeamSpeak client library in Rust that the bot connects with. Without it the bot would not exist.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
