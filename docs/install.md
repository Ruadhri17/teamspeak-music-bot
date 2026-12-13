# Installing the music bot

For the administrator of the server the bot runs on, Linux on x86_64 or aarch64.

| Runtime dependency | Version | Check with |
| --- | --- | --- |
| glibc | 2.35 or newer | `ldd --version` |
| ffmpeg | 6.0 or newer (older versions cannot play local files and event sounds) | `ffmpeg -version` |
| Python | 3.11 or newer, for yt-dlp | `python3 --version` |

Setup installs ffmpeg and Python from the package manager, so your system's packages must be new enough. The other requirements, such as the bot's permissions on the TeamSpeak server, are in the [README](../README.md#requirements).

## Quick install

```sh
curl -fsSL https://raw.githubusercontent.com/Ruadhri17/teamspeak-music-bot/main/install.sh | sh
```

The script downloads the latest release, checks its SHA-256 sum and starts `tsmusic setup` as root (through `sudo`). Setup asks:

1. **Which programs to install or update**, with the missing ones selected:
   - `ffmpeg`, from your package manager (apt, dnf or pacman). It decodes every track.
   - `yt-dlp`, the latest release from GitHub. It finds and streams YouTube and SoundCloud.
   - `deno`, the latest release from GitHub. yt-dlp needs it to run YouTube's JavaScript.

   Downloads from GitHub are checked against their published SHA-256 sums. The bot does not start without these three programs.
2. **Whether to create the config and the secrets**, on the first run: the server address, the bot's nickname, the home channel, how many bots to run and the passwords (empty ones are left out). Existing files are kept.
3. **Whether to run the bot as a systemd service**, when systemd runs.
4. **Whether to encrypt the secrets**, see [Encrypted secrets](#encrypted-secrets).

At the end setup lists where everything is:

| What | Where |
| --- | --- |
| User and group | `tsmusic` |
| Config and secrets | `/etc/tsmusic/config.toml`, `/etc/tsmusic/secrets.toml`, and a bot's own file such as `/etc/tsmusic/bots/bot1.toml`. The bot may write to this folder for `!config set`, after which `config.toml` belongs to `tsmusic`. `secrets.toml` must be owned by `tsmusic` and readable by nobody else (mode `0600`), or the bot refuses to start |
| The bot's own files (identity) | `/var/lib/tsmusic`, for the bots after the first in `bots/botN/` |
| The binary | `/usr/local/bin/tsmusic` |
| The systemd unit | `/etc/systemd/system/tsmusic.service`, with the service |

Start the bot and enable it at boot with `sudo systemctl enable --now tsmusic`, and follow the log with `journalctl -u tsmusic -f`. Without the service, run it in the foreground with `sudo -u tsmusic tsmusic run`.

Every command reads `/etc/tsmusic/config.toml` unless `--config` names another file. `setup`, `update` and `secrets edit` work only with `/etc/tsmusic`.

### First steps on the server

- With `--yes`, setup asks nothing and the config has one bot and the server `localhost`. Before the first start, set `address`, `nickname` and `home_channel` in `/etc/tsmusic/config.toml` and the passwords in `/etc/tsmusic/secrets.toml`.
- Nobody is an admin, so nobody can use `!config`, until you set `permissions.admin_groups` in `config.toml` to your admins' server groups, by name or ID, e.g. `admin_groups = ["Server Admin"]`, and reload as below.
- Give the bot a server group with the permissions it needs, see the [requirements](../README.md#requirements).

## Changing the settings

[config.example.toml](../config.example.toml) lists every setting with its default and what it does. Settings marked `[live]` apply without a restart: after editing `config.toml`, run `sudo systemctl reload tsmusic` or have an admin send `!config reload`. Admins can also change a setting with [`!config set`](commands.md#config-admins-only), which saves it to the file. The log says what was applied and what waits for a restart. `tsmusic check-config` checks the file by hand.

The bot reads `secrets.toml` (the passwords and the proxy) only at start: after changing it, run `sudo systemctl restart tsmusic`.

## Options

Options of `install.sh` go to `tsmusic setup`, e.g. `curl ... | sh -s -- --yes`.

| Option | What it does |
| --- | --- |
| `--yes` | Takes the defaults without asking: installs what is missing, creates the config and the secrets from the templates, sets up the service and leaves the encryption as it is. |
| `--update` | Downloads yt-dlp and deno again, updates ffmpeg and restarts a running service. With the script it also installs the latest bot, see [Updating](#updating). |
| `--dry-run` | Only shows the commands setup would run. |
| `--tools-only` | Installs only the programs, e.g. on a development machine. |

`TSMUSIC_VERSION=v0.2.0` before `sh` installs a release other than the latest, `TSMUSIC_CHANNEL=main` the newest [build of main](#builds-of-main).

## Without the script

Download `tsmusic-<architecture>-unknown-linux-gnu` and `SHA256SUMS` from the release, check the sum with `sha256sum -c --ignore-missing SHA256SUMS`, then run `sudo ./tsmusic-<architecture>-unknown-linux-gnu setup`.

## More bots

Up to 20 bots can play in different channels at once, all in one service. Setup asks how many on the first run. Later, set `fleet.bots` with `!config set`, or in `config.toml` followed by a reload. When the number goes down, the bots with the highest numbers leave at once.

Each bot has its own identity: `bot1` the one of `teamspeak.identity_file`, the others theirs in `/var/lib/tsmusic/bots/botN/`, so a bot comes back the same after the number goes down and up again.

A bot without a nickname of its own in `bots/botN.toml` gets the nickname of `config.toml` with its number: `MusicBot 2`. To put the number elsewhere, write `{id}` in the nickname, e.g. `MusicBot{id} - check the description`: every bot, the first one too, gets its number there and none at the end. `{id}` also works in the description and in event texts, and `{{id}}` shows a literal `{id}`.

The server sees each bot as its own client, and a bot gets its identity when it first joins (the log says `created TeamSpeak identity`). Add every bot to one server group with what a bot needs (see the [requirements](../README.md#requirements)) from its menu in TeamSpeak. To have every bot join once, set `fleet.ready` to the number of bots for a while.

Only `fleet.ready` free bots (1 by default), counted over all home channels, wait at home. The others stay off the server: when someone takes a free bot, the parked bot with the lowest number joins. A free bot beyond `fleet.ready` leaves after `fleet.leave_after` (5 minutes by default) at home with nothing to play, no paused song and no song being looked up. The highest numbers leave, so the lowest stay. Set `fleet.ready` to the number of bots to keep every bot on the server.

A parked bot that cannot get on the server, for example when it is full, stays parked and the next one joins instead. It is tried again when a bot is needed 10 seconds later or more, and this does not count toward the limit of restarts in [Troubleshooting](#troubleshooting). A bot that the server removes or refuses restarts on its own while the others keep playing, within that limit. When it stays off, `sudo systemctl reload tsmusic` brings it back; `!config reload` does not.

All bots share the machine's address, the proxy and the cookie file, and `sources.max_parallel_lookups` counts their lookups together. Many bots playing YouTube get the address blocked sooner, see [YouTube on a server](youtube.md).

## Encrypted secrets

With the service and systemd 250 or newer, setup offers to encrypt the secrets with systemd credentials, in `/etc/tsmusic/secrets.cred`, which only root and the service can read. With a TPM the key stays in the TPM, not tied to the state of Secure Boot, so a firmware update does not lock the secrets out. Without one, systemd keeps the key in `/var/lib/systemd/credential.secret` on the same disk: a copy of `/etc` no longer shows the passwords, but root or a copy of the whole disk still can.

Change them with `sudo tsmusic secrets edit`, which opens an editor, checks them and restarts the service. Running setup again asks whether to keep them encrypted. Without systemd, keep the plain `secrets.toml`.

Keep a copy of the passwords and the proxy elsewhere: the secrets cannot be decrypted on another machine, nor after the TPM or `credential.secret` is lost. To start over, remove `/etc/tsmusic/secrets.cred` and `/etc/systemd/system/tsmusic.service.d/secrets.conf` and run setup, which asks for the passwords.

## Updating

```sh
sudo tsmusic update
```

The update does nothing when the bot is up to date. Otherwise it downloads the latest release for this machine, checks its SHA-256 sum and lets the new version check `/etc/tsmusic/config.toml`. If a setting was renamed or removed, it stops with the line or setting to fix and leaves the running bot as it is. Then the new version runs its own setup: it installs itself, downloads yt-dlp and deno again, updates ffmpeg, rewrites the unit and restarts the service, and the update checks that the service runs. The install script and `tsmusic setup` check an existing config the same way before they change anything.

| Option | What it does |
| --- | --- |
| `--version 0.3.0` | Installs this release instead of the latest, also an older one. |
| `--force` | Installs the release even when it is the running version, e.g. to repair an installation. |
| `--channel main` | Installs the newest build of main, see below. `--channel release` goes back to the releases. |

Versions before 0.3.0 have no `tsmusic update`: update them once with the install script and `--update`.

### Builds of main

Every change merged into main is built like a release and published as the pre-release `main-build`, which keeps only the newest build. It is not tested like a release: use it to try a fix before the next version.

```sh
sudo tsmusic update --channel main
```

Its version, shown by `tsmusic --version`, looks like `0.4.1-main.214+g1a2b3c4`: the next version, the number of commits on main and the commit. A plain `sudo tsmusic update` then takes the newer of the newest build of main and the latest release. A build of main counts as newer than the release it follows, even once that release is out, so the bot stays on main. To go back: `sudo tsmusic update --channel release --force`.

A fresh installation from main: `curl ... | TSMUSIC_CHANNEL=main sh`.

## Troubleshooting

- `tsmusic yt-check` fails with `Sign in to confirm you're not a bot`: YouTube blocks the server. Use a proxy or the cookies of a YouTube account, see [YouTube on a server](youtube.md).
- The bot cannot reach the TeamSpeak server, e.g. after a reboot that starts the bot first: it keeps trying, with waits growing from 10 seconds to 2 minutes. When the server restarts or the connection drops, the bot reconnects on its own, about every 10 seconds. It never gives up on a server it cannot reach.
- The server removes or refuses the bot (a kick, a ban, a wrong password): the bot tries again after 10 seconds, up to 5 times in 5 minutes, then stays off. When every bot stays off, the service stops and systemd does not start it again. `journalctl -u tsmusic` shows why; fix the cause and run `sudo systemctl restart tsmusic`. With more bots, see [More bots](#more-bots).

## Notes

- The service may write only to `/var/lib/tsmusic` and to `/etc/tsmusic`. It cannot read home directories, so keep `sources.local.music_dir` elsewhere, e.g. in `/srv/music`.
- Running setup again is safe: it installs what you select and rewrites the unit, but keeps the config and the secrets. Change the unit with `sudo systemctl edit tsmusic`, as setup overwrites the unit file.
