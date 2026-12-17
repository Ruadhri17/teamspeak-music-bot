# Configuring the bot

For the administrator of the server the bot runs on. [config.example.toml](../config.example.toml) lists every setting with its default, and `tsmusic setup` installs it as `/etc/tsmusic/config.toml`. This page explains what the settings do.

## How settings work

- **Files.** `config.toml` holds the settings. `secrets.toml` holds the passwords and the proxy, see [secrets.example.toml](../secrets.example.toml). With more bots, each may have its own file, see [Each bot's own file](fleet.md#each-bots-own-file).
- **Defaults.** Every key is optional, and a missing one keeps its default. An unknown key, such as a typo, or a wrong value stops the bot at start and names the line.
- **Durations** are text: `"30s"`, `"1m"`, `"10m"`, `"1h 30m"`.
- **Tags** in the example file say when a change applies:
  - `[live]`: on a reload, without a restart.
  - `[restart]`: a reload keeps the running value until the bot restarts.
  - `[unused]`: accepted and checked, but not used yet.
  - `[bot]`: a bot's own file may set it too.

After editing `config.toml`, run `sudo systemctl reload tsmusic`, or have an admin send `!config reload`. Admins can also change one setting from the chat with [`!config set`](commands.md#config-admins-only), which saves it to the file and keeps its comments. Paths to files and programs change only in the file. The log says what was applied and what waits for a restart. `tsmusic check-config` checks the file by hand.

The bot reads the secrets only at start: after changing them, run `sudo systemctl restart tsmusic`.

## TeamSpeak

`[teamspeak]`:

- `address`: host, `host:port`, IP or server nickname. The default port is 9987.
- `nickname` and `description`: `{id}` in them is the bot's number, 1 for the first, e.g. `"MusicBot{id}"`, and `{{` and `}}` write one brace. With more bots, a nickname without `{id}` gets the number after the first bot: MusicBot, MusicBot 2. To set its description, the bot needs the server permission `b_client_modify_own_description`.
- `identity_file`: relative to `paths.state_dir`.
- `home_channel`: an ID or a name or path (`"Parent/Channel"`). Not set, it is the server's default channel. A channel missing on the server leaves the bot in the channel it joined, and a reload that names a missing channel keeps the old home and logs a warning.
- `avatar`: an image the bot shows as its avatar, in any format ffmpeg reads (PNG, JPEG, GIF, WebP), up to 50 megapixels. The bot scales it down to fit 300x300 pixels and uploads it as a JPEG, or as a PNG when it has transparent parts. Not set, the bot clears its avatar. A reload reads the image again, so a changed image under the same name is uploaded too. The upload needs the server's file transfer port (TCP 30033 by default) open to the bot and the permission `i_client_max_avatar_filesize`, which a fresh server gives guests. The bot's user must be able to read it, and the service does not see `/home` or `/tmp`: keep it next to the config, e.g. `/etc/tsmusic/avatar.png`. A missing file stops the start, and a missing file or an image ffmpeg cannot read fails a reload. At the start, an image ffmpeg cannot read only logs a warning and the bot keeps the avatar it had.

## Audio

`[audio]`:

- `bitrate`: Opus kb/s, 32-192. It also chooses the quality of an [HLS radio](sources.md#hls-streams).
- `complexity`: the Opus encoder's complexity, 0-10.
- `start_buffer`: the sound gathered before the bot starts speaking, also after the buffer ran dry. A shorter sound starts once it is all in.
- `max_buffer`: the upper limit of the buffer, at most 60s. The next song opens this long before the current one ends, so a buffer shorter than the opening of a song leaves a gap. `tsmusic yt-check` shows how long a YouTube song takes to open on your machine.
- `default_volume`: the volume after a start, 0-100. The scale is logarithmic: 50 is about -21 dB.
- `max_volume`: the highest volume `!volume` allows, 0-100.
- `pause_release_after`: `[unused]`, not implemented yet.

## Events

The bot reacts to what happens around it with events. Each event is a section such as `[events.on_idle]`.

| Event | When it runs | Default |
| --- | --- | --- |
| `on_connect` | The bot connected to the server, also after a reconnect | Nothing |
| `on_disconnect` | The bot disconnects on shutdown. It has only `message`, the reason users see, which may use only `{id}` | Nothing |
| `on_idle` | Nothing played for `delay` away from home. A paused song counts as nothing playing | Goes home after 10 minutes |
| `on_alone` | The bot was alone in its channel for `delay`, away from home | Goes home after 1 minute |
| `on_party` | Someone is in the bot's channel and nothing plays, away from home | Nothing |
| `on_song_start` | A song from the queue started. Every action but `sound` | Nothing |

### Actions

Every action is optional, and an event without actions does nothing. A section written in the file has only the actions it lists.

| Action | What it does |
| --- | --- |
| `delay` | Waits this long after the condition is met, `"0s"` by default. `on_idle` and `on_alone` need more than 0 |
| `set_volume` | 0-100, at most `audio.max_volume`, or `"{default}"` for `audio.default_volume`. Like `!volume`, so the sound plays with it already |
| `message` | A channel message |
| `avatar` | Only in `on_song_start`: `"song"` shows the picture of the song as the bot's avatar, see [Song pictures](#song-pictures) |
| `sound` | Plays a sound outside the queue, to its end, see [Event sounds](#event-sounds) |
| `move_to` | `"home"`, or `{ channel = 22 }` / `{ channel = "Parent/Channel" }` |
| `description` | Sets the bot's description, `""` clears it |
| `nickname` | Sets the bot's nickname, 3-30 characters |

They run in this order, whatever the order in the file, and the actions after `sound` wait for its end. A description or nickname stays as an event set it, until another event sets it back.

### Event sounds

A sound is a file, or a link to a YouTube, SoundCloud or Twitch video. The bot looks a link up once after it starts, and each time a link plays it starts a few seconds later than a file. A playlist link plays only its first track. A live stream on Twitch or YouTube or a radio cannot be a sound, as it never ends, and neither can a link to any other site, as it plays as a radio.

### Song pictures

With `avatar = "song"` in `on_song_start`, the bot's avatar is the picture of the song that plays: the thumbnail of a YouTube video or a Twitch broadcast, the artwork of a SoundCloud track (or its uploader's picture), or the logo a directory lists for a station found by its name. A local file, or a station played by its link, has none, and the bot shows `teamspeak.avatar` for it. Once no song plays, after the last song or `!queue clear`, the avatar is `teamspeak.avatar` again, or none when ffmpeg could not read that image. A pause keeps the picture.

The bot fetches the picture itself, from public addresses only, like a radio. Each new picture is an upload, which needs what `teamspeak.avatar` needs. A `delay` of a few seconds keeps a quick `!next` from changing the avatar for every song it skips.

### Welcome and goodbye

An `on_party` sound is a welcome. Songs added while it plays start right after it. While a song is paused, the bot skips the welcome.

A sound before `on_idle` or `on_alone` moves the bot home is a goodbye, and it ends a paused song. While it plays:

- adding or resuming a song, `!queue jump`, or `!next` with songs in the queue cancels the return, and the bot stays. A song asked for during the goodbye keeps the bot even when finding it takes longer than the sound, and the bot leaves if nothing is found;
- `!next` with an empty queue or `!queue clear` ends the goodbye, and the bot leaves at once;
- dragging the bot to another channel cancels the return.

With or without a sound, a song still being looked up when `on_idle` or `on_alone` fires keeps the bot the same way.

Arriving home, however it got there, the bot clears the queue. Music playing for nobody at home stops after `on_alone`'s delay.

### Placeholders

| Placeholder | Where | What it shows |
| --- | --- | --- |
| `{default}` | `description`, `nickname` | The value from `[teamspeak]` |
| `{song}` | `on_song_start` | The full name of the song: `artist - track` when the artist is known, otherwise the title |
| `{artist}` | `on_song_start` | The artist, empty when unknown |
| `{track}` | `on_song_start` | The track without the artist when it is known, otherwise the whole title |
| `{source}` | `on_song_start` | Where the song comes from, e.g. YouTube |
| `{id}` | Every text | The bot's number, 1 for the first |

`"{artist} - {track}"` gives ` - title` for a song without an artist, `{song}` does not. `{{` and `}}` write one brace, so `"{{song}}"` shows `{song}`. A single brace that does not start a placeholder, as in `"{my text}"`, stays as it is.

A nickname with placeholders is cut to 30 characters. With more bots, an event's nickname without `{default}` or `{id}` would be the same for every bot, and the server refuses a nickname another client has. Use `{default}`, which has the bot's number, e.g. `"{default} - {song}"`, or `{id}`, e.g. `"MusicBot{id} - {song}"`, and keep it short, as the cut may take the number.

## Queue

`[queue]`:

- `max_len`: the longest queue, unlimited when not set. A full queue refuses `!play`, and a playlist adds what fits.
- `show_page_size`: the songs on one page of `!queue`, 1-30.

## Permissions

`[permissions]` names server groups by name (case-insensitive) or ID, e.g. `["Admin", 6]`. Everyone in the bot's channel controls it, and the server decides who may drag it.

- `admin_groups`: may use `!config` and summon the bot while it is busy elsewhere. Empty, there are no admins. With more bots, see [Admins](fleet.md#admins).
- `blocked_groups`: may neither control nor summon the bot. Admin takes precedence.

## Sources

`[sources]`:

- `default`: the source of a search phrase without `--source`: `youtube`, `soundcloud` or `local`.
- `max_playlist_len`: the most songs one playlist link adds. The rest is left out.
- `max_parallel_lookups`: the lookups of `!play`, `!search`, `!pick` and event sound links running at once, one yt-dlp each, in all bots together. The rest wait their turn, at most 10 `!play` and `!pick` on one bot: more are refused until their songs reach the queue. Raise it on a stronger machine.
- `search_results`: the results `!search` lists, at most 10. `!search --album` reads each album it found, about a second each, so 10 results take about 10 s there.

### YouTube

`[sources.youtube]`:

- `player_clients`: the YouTube clients tried first, much faster than yt-dlp's defaults. A song gets 20 s to start with them and 60 s with yt-dlp's choice. A lookup that fails with them is retried with yt-dlp's own choice. A song found with them by its link, with `!play` or `!pick`, starts from that lookup, without asking YouTube again, when it plays within an hour. A song that does not start gets one more try with them, two when it started from its lookup, then the last try goes to yt-dlp's choice. After `Sign in to confirm you're not a bot`, or an age check with `cookies_file` set, yt-dlp's choice comes at once, since only an account passes these. Without `cookies_file` an age check ends the song. `[]` always lets yt-dlp choose.
- `cookies_file`: the cookies of a YouTube account, for a server YouTube blocks and for age-restricted videos. Not set, no account is used. The file belongs to the bot's user with mode `0600`, and only yt-dlp's default clients use it: on a blocked server set `player_clients = []` too, or every song first fails without the account. See [Cookies](youtube.md#cookies).

A proxy for yt-dlp goes into `secrets.toml`, see [A proxy](youtube.md#a-proxy).

### Local files

`[sources.local]`:

- `music_dir`: the folder `--source local` plays from. Paths outside it are refused. Not set, the local source is disabled. The service cannot read home directories, so keep it elsewhere, e.g. in `/srv/music`.

## Paths

`[paths]` changes only in the file, not with `!config set`. `state_dir` and `secrets_file` apply after a restart, the programs on a reload.

- `state_dir`: the bot's identity. Setup sets it to `/var/lib/tsmusic`.
- `secrets_file`: the passwords and the proxy. It must have mode `0600`.
- `ffmpeg_path` and `yt_dlp_path`: the programs. yt-dlp runs YouTube, SoundCloud and Twitch.

## Logging

`[logging]`:

- `level`: `error`, `warn`, `info`, `debug` or `trace`. `RUST_LOG` takes precedence.
- `metrics_interval`: how often the audio statistics while playing are summed up: frames, encoding time, underruns and late ticks. They are logged at debug, and at warn when the buffer ran dry or the audio clock had to start over, the gaps listeners may hear.

## Fleet

`[fleet]` sets how many bots run and how many wait at home: `bots`, `ready` and `leave_after`. See [Running more bots](fleet.md).
