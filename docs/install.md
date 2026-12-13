# Installing the music bot

For the administrator of the server the bot runs on. The bot runs on Linux, on x86_64 or aarch64.

| Runtime dependency | Version | Check with |
| --- | --- | --- |
| glibc | 2.35 or newer | `ldd --version` |
| ffmpeg | 6.0 or newer, for local files and event sounds | `ffmpeg -version` |
| Python | 3.11 or newer, for yt-dlp | `python3 --version` |

Setup installs ffmpeg and Python from the package manager, so your system's packages must be new enough. The other requirements, such as the permissions of the bot on the TeamSpeak server, are in the [README](../README.md#requirements).

## Quick install

```sh
curl -fsSL https://raw.githubusercontent.com/Ruadhri17/teamspeak-music-bot/main/install.sh | sh
```

The script downloads the bot from the latest release, checks its SHA-256 sum and starts `tsmusic setup` as root (through `sudo`). Setup asks:

1. **Which programs to install or update.** Missing ones are already selected:
   - `ffmpeg`, from your package manager (apt, dnf or pacman). It decodes every track.
   - `yt-dlp`, the latest release from GitHub. It finds and streams YouTube and SoundCloud.
   - `deno`, the latest release from GitHub. yt-dlp needs it to run YouTube's JavaScript.

   Setup checks downloads from GitHub against their published SHA-256 sums. The bot does not start without these three programs.
2. **Whether to create the config and the secrets**, on the first run. It then asks for the server address, the bot's nickname, the home channel, how many bots to run and the passwords, and leaves out empty passwords. Setup keeps existing files and asks nothing about them.
3. **Whether to run the bot as a systemd service**, when systemd runs.
4. **Whether to encrypt the secrets**, see [Encrypted secrets](#encrypted-secrets).

At the end setup lists where everything is:

| What | Where |
| --- | --- |
| User and group | `tsmusic` |
| Config and secrets | `/etc/tsmusic/config.toml`, `/etc/tsmusic/secrets.toml`, and the bot's own file `/etc/tsmusic/bots/bot1.toml` when it has one. The bot may write to this folder for `!config set`, after which `config.toml` belongs to `tsmusic`. `secrets.toml` must stay owned by `tsmusic` and readable by nobody else (mode `0600`), otherwise the bot refuses to start |
| The bot's own files (identity) | `/var/lib/tsmusic`, for the bots after the first in `bots/botN/` |
| The binary | `/usr/local/bin/tsmusic` |
| The systemd unit | `/etc/systemd/system/tsmusic.service`, with the service |

Start the bot and enable it at boot with `sudo systemctl enable --now tsmusic`, and follow the log with `journalctl -u tsmusic -f`. Without the service, run the bot in the foreground with `sudo -u tsmusic tsmusic run`.

Every command reads `/etc/tsmusic/config.toml` unless `--config` names another file. `setup`, `update` and `secrets edit` work only with `/etc/tsmusic`.

### First steps on the server

- With `--yes` setup asks nothing: the config has one bot and the server `localhost`. Before the first start, set `address`, `nickname` and `home_channel` in `/etc/tsmusic/config.toml` and the passwords in `/etc/tsmusic/secrets.toml`.
- Nobody is an admin until you name one: `permissions.admin_groups` is empty by default, so nobody can use `!config`. Set it in `config.toml` to the server groups of your admins, by name or ID, for example `admin_groups = ["Server Admin"]`, then reload as below.
- Give the bot a server group with the permissions it needs, see the [requirements](../README.md#requirements).

## Changing the settings

[config.example.toml](../config.example.toml) lists every setting with its default and what it does. Settings marked `[live]` apply without a restart: after editing `config.toml`, run `sudo systemctl reload tsmusic`, or have an admin send `!config reload`. Admins can also change one setting with `!config set`, which saves it to the file, see [`!config`](commands.md#config-admins-only). The log says what was applied and what waits for a restart.

The bot reads `secrets.toml` (the passwords and the proxy) only at start. After changing it, restart the bot with `sudo systemctl restart tsmusic`.

To check the config by hand after editing it, run `tsmusic check-config`.

## Options

Options of `install.sh` go to `tsmusic setup`, for example `curl ... | sh -s -- --yes`.

| Option | What it does |
| --- | --- |
| `--yes` | Takes the defaults without asking: installs what is missing, creates the config and the secrets from the templates, sets up the service and leaves the encryption as it is. |
| `--update` | Downloads yt-dlp and deno again, updates ffmpeg with the package manager and restarts a running service. With the script it also installs the latest bot, see [Updating](#updating). |
| `--dry-run` | Changes nothing, only shows the commands setup would run. |
| `--tools-only` | Installs only the programs, e.g. on a machine for development. |

`TSMUSIC_VERSION=v0.2.0` before `sh` installs a release other than the latest. `TSMUSIC_CHANNEL=main` installs the newest build of the main branch instead, see [Builds of main](#builds-of-main).

## Without the script

Download `tsmusic-<architecture>-unknown-linux-gnu` and `SHA256SUMS` from the release, check the sum with `sha256sum -c --ignore-missing SHA256SUMS`, then run `sudo ./tsmusic-<architecture>-unknown-linux-gnu setup`.

## More bots

Several bots can play in different channels at once, up to 20, all in one service. Setup asks how many on the first run. Later, set `fleet.bots` with `!config set`, or in `config.toml` followed by a reload. When the number goes down, the bots with the highest numbers leave at once.

Each bot has its own identity. `bot1` keeps the one of `teamspeak.identity_file`, and the others keep theirs in `/var/lib/tsmusic/bots/botN/`, so a bot comes back the same after the number goes down and up again.

A bot without a nickname of its own in `bots/botN.toml` gets the nickname of `config.toml` with its number: `MusicBot 2`. To put the number somewhere else, write `{id}` in the nickname, for example `MusicBot{id} - check the description`. Each bot then gets its own number there, the first one too, and no number is added at the end. `{id}` also works in the description and in the texts of events. To write a literal brace, double it: `{{id}}` shows `{id}`.

The server sees each bot as its own client. A bot gets its identity when it first joins the server, and the log names it (`created TeamSpeak identity`). Put the identities of all bots in one server group with what a bot needs (see the [requirements](../README.md#requirements)). Add a bot to the group from its menu in TeamSpeak once it is on the server, like any other client. A bot that has not joined yet has no identity, so to have every bot join once, set `fleet.ready` to the number of bots for a while.

Only `fleet.ready` free bots (1 by default) wait at home. The others stay off the server until they are needed: when someone takes a free bot, the parked bot with the lowest number joins. A free bot beyond `fleet.ready` leaves after `fleet.leave_after` (5 minutes by default) at home with nothing to play, no paused song and no song being looked up. Of the free bots, those with the highest numbers leave, each after its own wait, so the lowest numbers stay on the server. `fleet.ready` counts the free bots of all home channels together. Set it to the number of bots to keep every bot on the server.

A parked bot that cannot get on the server while other bots are on it, for example when the server is full, stays parked and the next parked bot joins instead. It is tried again when a bot is needed 10 seconds later or more. This does not count toward the limit of restarts below.

A bot that is kicked or banned, or that the server refuses (a wrong password, for example), joins again after 10 seconds while the others keep playing. After 5 such restarts in 5 minutes it stays off until `sudo systemctl reload tsmusic`; `!config reload` does not bring it back. When every bot stays off, the service stops and systemd does not start it again: start it with `sudo systemctl restart tsmusic`. A server restart or a lost connection does not count toward this limit, see [Troubleshooting](#troubleshooting).

All the bots look up songs from the one machine, so YouTube sees one address for all of them, and many bots playing YouTube make it block that address sooner. The proxy and the cookie file are the same for every bot, and `sources.max_parallel_lookups` counts the lookups of all bots together. See [YouTube on a server](youtube.md).

## Encrypted secrets

With the service and systemd 250 or newer, setup offers to encrypt the secrets with systemd credentials. They move to `/etc/tsmusic/secrets.cred`, which only root and the service can read. On a machine with a TPM the key stays in the TPM, not tied to the state of Secure Boot, so a firmware update does not lock the secrets out. Without a TPM, systemd keeps the key in `/var/lib/systemd/credential.secret` on the same disk: a copy of `/etc` alone no longer shows the passwords, but root or a copy of the whole disk still can.

Change them with `sudo tsmusic secrets edit`: it opens them in an editor, checks them and restarts the service. Running setup again asks whether to keep them encrypted. Without systemd, keep the plain `secrets.toml`.

Keep a copy of the passwords and the proxy elsewhere: the secrets cannot be decrypted on another machine, nor after the TPM or `credential.secret` is lost. To start over then, remove `/etc/tsmusic/secrets.cred` and `/etc/systemd/system/tsmusic.service.d/secrets.conf` and run setup, which asks for the passwords.

## Updating

```sh
sudo tsmusic update
```

The update finds the latest release and does nothing when the bot is up to date. Otherwise it downloads the bot for this machine, checks its SHA-256 sum and lets the new version check `/etc/tsmusic/config.toml`. If a setting was renamed or removed, the update stops with the line or the setting to fix and leaves the running bot as it is. Then the new version runs its own setup: it installs itself, downloads yt-dlp and deno again, updates ffmpeg with the package manager, rewrites the unit and restarts the service. At the end the update checks that the service is running.

| Option | What it does |
| --- | --- |
| `--version 0.3.0` | Installs this release instead of the latest, also an older one. |
| `--force` | Installs the release even when it is the running version, e.g. to repair an installation. |
| `--channel main` | Installs the newest build of the main branch, see below. `--channel release` goes back to the releases. |

Versions before 0.3.0 have no `tsmusic update`. Update them once with the install script and `--update`.

The install script and `tsmusic setup` check an existing `/etc/tsmusic/config.toml` the same way before they change anything. A config the new version refuses stops them with the line or the setting to fix, and the running bot is left as it is.

### Builds of main

Every change merged into the main branch is built like a release and published as the pre-release `main-build`, which keeps only the newest build. It has what is not released yet, but it is not tested like a release: use it to try a fix before the next version.

```sh
sudo tsmusic update --channel main
```

A build of main has a version like `0.4.1-main.214+g1a2b3c4`: the next version, the number of commits on main and the commit. `tsmusic --version` shows it. After that, a plain `sudo tsmusic update` compares the newest build of main with the latest release and takes the newer one. A build of main counts as newer than the release it follows, even once that release is out, so the bot stays on main. To go back to the latest release: `sudo tsmusic update --channel release --force`.

A fresh installation from main: `curl ... | TSMUSIC_CHANNEL=main sh`.

## Troubleshooting

- If `tsmusic yt-check` fails with `Sign in to confirm you're not a bot`, YouTube blocks the server. Send yt-dlp through a proxy or give the bot the cookies of a YouTube account, see [YouTube on a server](youtube.md).
- When the bot cannot reach the TeamSpeak server, for example after a reboot that starts the bot first or while the network is down, it keeps trying, with waits that grow from 10 seconds to 2 minutes. When the server restarts or the connection drops while the bot is on it, the bot reconnects on its own, about every 10 seconds while the server is down. Neither counts toward the limit of restarts below: the bot never gives up on a server it cannot reach.
- When the server removes or refuses the bot (a kick, a ban, a wrong password), the bot tries again after 10 seconds, up to 5 times in 5 minutes, then stays off. When every bot stays off, which with one bot means that one, the service stops and systemd does not start it again. `journalctl -u tsmusic` shows why the server refused the bot. Fix the cause, then run `sudo systemctl restart tsmusic`. With more bots, see [More bots](#more-bots).

## Notes

- The service may write only to `/var/lib/tsmusic` and to `/etc/tsmusic`, for `!config set`. It cannot read home directories, so keep `sources.local.music_dir` elsewhere, e.g. in `/srv/music`.
- Running setup again is safe. It installs what you select and rewrites the unit, but keeps the config and the secrets. Change the unit with `sudo systemctl edit tsmusic`: setup overwrites the unit file itself.
