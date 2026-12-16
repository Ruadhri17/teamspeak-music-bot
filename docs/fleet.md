# Running more bots

For the administrator of the server the bot runs on. Up to 20 bots can play in different channels at once, all in one service, named `bot1`, `bot2` and so on. How users summon and list them is in [`!summon`](commands.md#summon-number) and [`!bot list`](commands.md#bot-list).

## Adding bots

Setup asks how many bots to run the first time. Later, set `fleet.bots` with `!config set`, or in `config.toml` followed by a reload. New bots join when `fleet.ready` asks for them. When the number goes down, the bots with the highest numbers leave at once.

## Identities and the server group

Each bot has its own identity: `bot1` the one of `teamspeak.identity_file`, the others theirs in `bots/botN/identity.toml` in `paths.state_dir` (`/var/lib/tsmusic` after setup). So a bot comes back the same after the number goes down and up again.

The server sees each bot as its own client, and a bot gets its identity when it first joins (the log says `created TeamSpeak identity`). Add every bot, from its menu in TeamSpeak, to one server group with what a bot needs, see [The bot on the TeamSpeak server](install.md#the-bot-on-the-teamspeak-server). To have every bot join once, set `fleet.ready` to the number of bots for a while.

## Nicknames

A bot without a nickname of its own gets the nickname of `config.toml` with its number: `MusicBot 2`. To put the number elsewhere, write `{id}` in the nickname, e.g. `MusicBot{id} - check the description`: every bot, the first one too, gets its number there and none at the end. `{id}` also works in the description and in event texts, and `{{id}}` shows a literal `{id}`. An event that sets the nickname needs `{default}` or `{id}` too, see [Placeholders](config.md#placeholders).

## Free and parked bots

Only `fleet.ready` free bots (1 by default), counted over all home channels, wait at home. The others stay off the server, parked: when someone takes a free bot, the parked bot with the lowest number joins. A free bot beyond `fleet.ready` leaves after `fleet.leave_after` (5 minutes by default) at home with nothing to play, no paused song and no song being looked up. The highest numbers leave, so the lowest stay. Set `fleet.ready` to the number of bots to keep every bot on the server.

A parked bot that cannot get on the server, for example when it is full, stays parked and the next one joins instead. It is tried again when a bot is needed 10 seconds later or more.

## Each bot's own file

A bot may have its own file, `bots/botN.toml` next to `config.toml`, with its own values of the settings tagged `[bot]`: its nickname, description, home channel and avatar, its volumes, events, queue, permissions and default source. For example, in `bots/bot2.toml`:

```toml
[teamspeak]
home_channel = 23
```

- Other settings are the same for every bot and live only in `config.toml`.
- A relative path in a bot's file, like a sound, is relative to the folder of `config.toml`.
- An event section in a bot's file replaces the whole section of `config.toml`.

`!config set` writes a `[bot]` setting to the bot's own file when it has one or there is more than one bot, and to `config.toml` otherwise. An event setting copies the rest of its section from `config.toml` into the bot's file. `!config set --all` writes to `config.toml` for every bot and names the bots whose own files keep another value. To give such a bot the shared value, remove the setting from its file and reload. A change of `config.toml` is checked against every bot's file, and the other bots apply it at once and log their answers. One `set` runs at a time across all bots.

## Admins

The admins of `admin_groups` in `config.toml` are admins of every bot. Admins named only in a bot's own file may set only that bot's `[bot]` settings: shared settings and `!config set --all` need a group of `admin_groups` in `config.toml`.

## When a bot stops

A bot that the server removes or refuses restarts on its own while the others keep playing, up to the limit in [Troubleshooting](install.md#troubleshooting). A bot that stays off comes back with `sudo systemctl reload tsmusic`, not with `!config reload`. A parked bot that cannot get on does not count toward the limit.

## YouTube

All bots share the machine's address, the proxy and the cookie file, and `sources.max_parallel_lookups` counts their lookups together. Many bots playing YouTube get the address blocked sooner, see [YouTube on a server](youtube.md).
