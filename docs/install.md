# Installing the music bot

For the administrator of the server the bot runs on. The bot runs on Linux, on x86_64 or aarch64.

| Runtime dependency | Version | Check with |
| --- | --- | --- |
| glibc | 2.35 or newer | `ldd --version` |
| ffmpeg | 6.0 or newer, for local files and event sounds | `ffmpeg -version` |
| Python | 3.11 or newer, for yt-dlp | `python3 --version` |

Setup installs ffmpeg and Python from the package manager, so the versions of your system's packages count.

## Quick install

```sh
curl -fsSL https://raw.githubusercontent.com/Ruadhri17/teamspeak-music-bot/main/install.sh | sh
```

The script downloads the bot from the latest release, checks its SHA-256 sum and starts `tsmusic setup` as root (through `sudo`). Setup asks two things:

1. **Which programs to install or update.** Missing ones are already selected:
   - `ffmpeg`, from your package manager (apt, dnf or pacman). It decodes every track.
   - `yt-dlp`, the latest release from GitHub. It finds and streams YouTube and SoundCloud.
   - `deno`, the latest release from GitHub. yt-dlp needs it to run the JavaScript of YouTube.

   Downloads from GitHub are checked against their published SHA-256 sums. The bot does not start without these three programs.
2. **Whether to set up the service.** This creates:

   | What | Where |
   | --- | --- |
   | User and group | `tsmusic` |
   | Config and secrets | `/etc/tsmusic/config.toml`, `/etc/tsmusic/secrets.toml` (existing files are kept). The bot may write this folder, for `!config set`, after which `config.toml` belongs to `tsmusic` |
   | The bot's own files (identity) | `/var/lib/tsmusic` |
   | The binary | `/usr/local/bin/tsmusic` |
   | The systemd unit | `/etc/systemd/system/tsmusic.service` |

Then:

1. Set the server in `/etc/tsmusic/config.toml`: `address`, `nickname`, `home_channel`.
2. Put the server and channel passwords in `/etc/tsmusic/secrets.toml`. The file must stay owned by `tsmusic` with mode `0600`, otherwise the bot refuses to start.
3. Start the bot and enable it at boot: `sudo systemctl enable --now tsmusic`
4. Follow the log: `journalctl -u tsmusic -f`

Later changes to the config: `sudo systemctl reload tsmusic` applies the settings marked `[live]` without a restart, admins can do the same with `!config reload`, or change one setting with `!config set`, which saves it to the file. The log says what was applied and what waits for a restart. `secrets.toml` (the passwords and the proxy) is read only at the start: after changing it, restart the bot with `sudo systemctl restart tsmusic`.

## Options

Options of `install.sh` go to `tsmusic setup`, for example `curl ... | sh -s -- --yes`.

| Option | What it does |
| --- | --- |
| `--yes` | Takes the defaults without asking: installs what is missing and sets up the service. |
| `--update` | Downloads yt-dlp and deno again, updates ffmpeg with the package manager and restarts a running service. With the script it also installs the latest bot, see [Updating](#updating). |
| `--dry-run` | Changes nothing, only shows the commands setup would run. |
| `--tools-only` | Installs the programs and skips the service, e.g. when you run the bot yourself. |

`TSMUSIC_VERSION=v0.2.0` before `sh` installs a release other than the latest. `TSMUSIC_CHANNEL=main` installs the newest build of the main branch instead, see [Builds of main](#builds-of-main).

## Updating

```sh
sudo tsmusic update
```

It finds the latest release and does nothing when the bot is up to date. Otherwise it downloads the bot for this machine, checks its SHA-256 sum and lets the new version check `/etc/tsmusic/config.toml`. If a setting was renamed or removed, the update stops with the line or the setting to fix and the running bot is left as it is. Then the new version runs its own setup: it installs itself, downloads yt-dlp and deno again, updates ffmpeg with the package manager, rewrites the unit and restarts the service. At the end the update checks that the service is running.

| Option | What it does |
| --- | --- |
| `--version 0.3.0` | Installs this release instead of the latest, also an older one. |
| `--force` | Installs the release even when it is the running version, e.g. to repair an installation. |
| `--channel main` | Installs the newest build of the main branch, see below. `--channel release` goes back to the releases. |

Versions before 0.3.0 have no `tsmusic update`. Update them once with the install script and `--update`.

The install script and `tsmusic setup` check an existing `/etc/tsmusic/config.toml` the same way before they change anything. A config the new version refuses stops them with the line or the setting to fix, and the running bot is left as it is.

To check the config by hand after editing it: `tsmusic --config /etc/tsmusic/config.toml check-config`.

### Builds of main

Every change merged into the main branch is built like a release and published as the pre-release `main-build`, which keeps only the newest build. It has what is not released yet, and it is not tested like a release: use it to try a fix before the next version.

```sh
sudo tsmusic update --channel main
```

A build of main has a version like `0.4.1-main.214+g1a2b3c4`: the next version, the number of commits on main and the commit. `tsmusic --version` shows it. After that a plain `sudo tsmusic update` looks at both the newest build of main and the latest release and takes the newer one. A build of main is newer than the release it follows, also once that release is out, so the bot stays on main. To go back to the latest release: `sudo tsmusic update --channel release --force`.

A fresh installation from main: `curl ... | TSMUSIC_CHANNEL=main sh`.

## Without the script

Download `tsmusic-<architecture>-unknown-linux-gnu` and `SHA256SUMS` from the release, check the sum with `sha256sum -c --ignore-missing SHA256SUMS`, then run `sudo ./tsmusic-<architecture>-unknown-linux-gnu setup`.

## Notes

- If `tsmusic yt-check` fails with `Sign in to confirm you're not a bot`, YouTube blocks the server. Send yt-dlp through a proxy or give the bot the cookies of a YouTube account, see [YouTube on a server](youtube.md).
- The service may write only to `/var/lib/tsmusic` and to `/etc/tsmusic`, for `!config set`. It cannot read home directories, so keep `sources.local.music_dir` elsewhere, e.g. in `/srv/music`.
- When the TeamSpeak server cannot be reached, for example after a reboot that starts the bot first or while the network is down, the bot keeps trying and waits up to 2 minutes between attempts. When the server refuses it (a ban, a wrong password), systemd starts it again a few times and then gives up, see `journalctl -u tsmusic`.
- Running setup again is safe. It installs what you select and rewrites the unit, but keeps the config and the secrets. Change the unit with `sudo systemctl edit tsmusic`, setup overwrites the file itself.
