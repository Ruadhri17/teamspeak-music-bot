# Controlling the music bot

The bot plays music into a TeamSpeak channel. Control it with commands in the **channel chat** or in a **private message** (double-click the bot).

Every command is `!` and one word, such as `!play` or `!queue`. Some take more words: `!queue remove 3`, `!config get audio.bitrate`.

## Getting help

- `!help` lists every command.
- `!play help`, `!queue help` and `!config help` explain those commands. `--help` works too, and a bare `!config` lists its commands. To search for a song called "help", write `!play --track help`.
- A typo such as `!paly` gets `unknown command, did you mean !play?`. Words not close to any command are ignored.
- A command that takes no arguments, such as `!pause`, answers extra words with its usage: `usage: !pause`.

## Getting the bot into your channel

- An idle bot waits in its **home channel**. **Anyone** can take it from there: **drag it** to your channel (if the server permissions allow), or send it `!summon` in a **private message**.
- In someone's channel the bot is **busy**: only the people there and admins control it, and only admins can summon it away. The server permissions decide who may drag it.
- With more bots, `!summon` sent to a busy bot brings a free one. A bot dragged into a channel with another bot says so and goes home. Free bots share the home channel, where a command reaches all of them: play music elsewhere, or give each bot its own `home_channel`.
- Joining a channel with people in it, the bot may play a **welcome** sound. Songs added meanwhile start after it. While a song is paused, the bot skips the welcome.
- By default the bot goes home after **10 minutes** with nothing playing (a paused song counts as nothing) or **1 minute alone** in the channel. The bot administrator may change these times.
- Before leaving, the bot may play a **goodbye** sound, which ends a paused song. During it:
  - adding or resuming a song, `!queue jump`, or `!next` with songs queued keeps the bot. If finding the song takes longer than the sound, the bot waits for it, and leaves when nothing is found;
  - `!next` with an empty queue or `!queue clear` ends the goodbye, and the bot leaves at once;
  - dragging the bot to another channel cancels the return.
- Arriving home, however it got there, the bot **clears the queue**. Music playing to an empty home channel stops after the alone time (1 minute by default).

## Who can use commands

- **Users** in the bot's channel.
- **Admins**, from anywhere on the server. Only admins can summon a busy bot and use `!config`.

The bot's configuration names the admins by **server group** (by name or ID), and may **block** server groups from controlling or summoning it. The server permissions, not the bot, decide who may drag it. Ask your server admin if you are unsure of your role.

The bot refuses commands from other channels with a short message, except `!help`, `!ping`, `!summon` and `!bot list`. On the server chat the bots answer only `!summon` and `!bot list`, in a private message, and point other commands to the channel chat or a private message.

## Command overview

| Command | What it does |
| --- | --- |
| `!play <link>` | Adds a track, an album or a playlist by its link |
| `!play <search phrase>` | Adds the first track found |
| `!play --album <search phrase>` | Adds all tracks of the first album found |
| `!play --playlist <search phrase>` | Adds all tracks of the first public playlist found |
| `!play --source <source> <search phrase>` | Searches another source than the default one |
| `!search [--source <source>] <search phrase>` | Lists a few results to choose from |
| `!pick <number>` | Adds that result of your last `!search` |
| `!pause` | Pauses, keeping the queue |
| `!resume` | Resumes the paused song, or starts the queue |
| `!next` / `!skip` | Skips to the next song |
| `!current` | Shows the song playing now, a link to its page and how far it has played |
| `!queue [page]` | Shows the current song and the numbered queue |
| `!queue remove <number>` | Removes that song from the queue |
| `!queue remove <from>..<to>` | Removes the songs between both numbers, both included |
| `!queue remove last` | Removes the last song |
| `!queue remove <name>` | Removes the one song whose name contains these words |
| `!queue jump <number>` | Plays that song, removing the songs before it |
| `!queue clear` | Stops the current song and empties the queue |
| `!summon [number]` | *(private message)* Brings this bot, a free one, or the bot of that number to your channel |
| `!bot list` | Shows every bot and whether it is free |
| `!volume [0-100]` | Shows or sets the volume |
| `!ping` | Checks that the bot answers |
| `!config list [section]` | *(admins only, private message)* Lists the settings |
| `!config get <key>` | *(admins only, private message)* Shows one setting |
| `!config set [--all] <key> <value>` | *(admins only, private message)* Changes a setting and saves it |
| `!config reload` | *(admins only, private message)* Reloads the config file after editing it |
| `!help` | Lists every command, see [Getting help](#getting-help) |

## Playback

### `!play`

```text
!play <link>
!play [--track | --album | --playlist] [--source <source>] <search phrase>
```

Examples:

```text
!play https://www.youtube.com/watch?v=<id>
!play https://soundcloud.com/<artist>/sets/<name>
!play https://www.twitch.tv/<channel>
!play https://stream.example.com/live.mp3
!play daft punk get lucky
!play --album random access memories
!play --playlist chill evening
!play --source soundcloud get lucky
!play --source radio groove salad
!play --source local jazz/so what.flac
```

For a **link**, the bot recognizes the service and whether it is a track, an album or a playlist, so it refuses a link with `--source`, `--track`, `--album` or `--playlist` (`flags are only for search phrases, add a link without them`). An album or playlist adds all its tracks in order.

YouTube:

- `youtube.com/watch?v=...`, `youtu.be/...`, `/shorts/...`, `/live/...` and `music.youtube.com/watch?v=...` add one video.
- `youtube.com/playlist?list=...` (also on `music.youtube.com`) adds the playlist, skipping private and deleted videos.
- A video opened from a playlist (`watch?v=...&list=...`) adds **only that video**. To add the playlist, copy the link of the playlist page.
- **Mixes** (playlists starting with `RD`, made by YouTube while you listen) are not supported.
- A playlist link adds at most **500** songs by default and leaves out the rest.
- Live streams play until you skip them. Streams and premieres that have not started yet are refused (`this stream or premiere has not started yet`) and left out of playlists.

SoundCloud:

- `soundcloud.com/<artist>/<track>` adds a track, `soundcloud.com/<artist>/sets/<name>` an album or playlist, with the same song limit. Deleted or private tracks of a set are skipped, and the bot says how many songs it added: `added 2 of 3 songs from ...`.
- A long set starts playing after a few seconds, and the rest joins the queue as the bot reads it. Songs added later still come after the whole set, and `!queue clear` stops the reading. If a part cannot be read, the set ends there: `added 10 of 182 songs from ..., SoundCloud did not answer in time`.
- Short links from the app (`on.soundcloud.com/...`) work when they lead to a track or a set.
- Private links (`.../s-...`), profiles and other pages (`soundcloud.com/<artist>`, `/discover`) are refused.
- Refused tracks:
  - Go+ tracks that offer only a **30-second preview** (`only a 30-second preview of this track is available`). A track that is really 30 seconds long plays.
  - Tracks not available in the bot's country (`this track is not available in the bot's country`). In a set the bot finds out when the track's turn comes, says so and plays the next one.
  - Tracks without a stream the bot can play, e.g. with only the original upload (`SoundCloud offers no stream of this track the bot can play`).
  - Tracks offered only encrypted (DRM), common with record labels (`this track is protected by DRM, the bot cannot play it`).

  Preview and DRM tracks are also left out of sets and search results.

Twitch:

- `twitch.tv/<channel>` plays the live broadcast until it ends, the connection drops or you skip it. Add the channel again to keep listening. A channel that is not live is refused (`this channel is not live now`), also when it goes offline while it waits in the queue.
- `twitch.tv/videos/<number>` plays a past broadcast or an upload from its start, even with a time in the link (`?t=...`). A broadcast still running is refused (`this broadcast is still running, add its channel instead`).
- Links of the embedded player (`player.twitch.tv/?channel=...` or `?video=...`) work like the channel or video they show.
- Clips and other pages are refused (`Twitch clips are not supported, add a channel or a video by its link`). Twitch cannot be searched.
- After pausing a live channel, `!resume` plays the last half minute or so that Twitch keeps, then goes on live. The rest of the pause is missed.
- `!current` shows the title of the broadcast with the channel as the artist: `SomeChannel - Chill beats (Twitch, live 1:05)`.
- Ads play like the rest of the stream. During an ad Twitch also sends video, so the server downloads about 30 times more data, a few MB per ad.
- A live channel cannot be an event sound, as it never ends. A video can.

Internet radio:

- Any other `http://` or `https://` link plays as a radio stream (Icecast or Shoutcast), such as the address a station gives for VLC. Without `http://` or `https://` the bot searches for the text instead.
- The link may be the stream or a `.pls` or `.m3u` playlist, whose first answering stream plays. Old Shoutcast servers (`ICY 200 OK`) work too.
- HLS streams (`.m3u8`) play from the last three listed files. On adding, the bot fetches the first file, and refuses a station that refuses it (some serve only certain countries) with its answer, e.g. `the radio answered with status 403`. Later failed fetches are skipped.
  - Of several qualities, the bot plays the smallest audio-only one not below `audio.bitrate` (more is lost on TeamSpeak), or else the best one. Unlabelled qualities count as audio-only up to 512 kbit/s. When all hold video, the separate audio plays, or else the smallest quality. A new `audio.bitrate` applies from the next station.
  - HLS has no song titles, so `!current` shows only the station.
  - Refused: encrypted streams (`this radio stream is encrypted, the bot cannot play it`), MP4 pieces or byte ranges (`this kind of HLS radio stream is not supported yet`), and a complete playlist, which is a recording (`this link is an audio file, not a radio stream`).
- A station plays until you skip it, it ends the stream, the connection drops, or nothing arrives for 20 seconds (for HLS, three file lengths if longer). The bot says why (`the radio ended its stream`, `the radio connection dropped`, `the radio stopped sending`, or the failed HLS fetch) and the queue moves on. Add the station again to keep listening.
- `!current` shows the station's name and its current song if it sends one: `Some Radio: Artist - Title (radio, live 12:03)`. Without a name it shows the server; a name or song of only punctuation, like `-`, counts as none. The song may change up to half a minute before it is heard. Stations do not send their programme.
- The bot connects only to public addresses. It refuses links to a private network (`192.168.x.x`, `10.x.x.x`, `localhost` and the like) or its own server, also through a redirect (`this link points to a private network`), web pages of other sites (`this link is not from a supported site or a radio stream`) and audio files (`this link is an audio file, not a radio stream`). A file that arrives faster than a radio is found out only when it starts.
- A link with a private token (`?token=...`) never reaches the chat or the log, and `!current` links to the station's homepage, not the stream. The channel still sees your `!play` message, so send it in a private message. The playlist is read on adding, so a short-lived token may expire in the queue.
- Pausing does not stop the station. `!resume` plays the ready audio (up to about half a minute), then goes on live, and the rest of the pause is missed. About a minute into a pause (later with a bigger `audio.max_buffer`) the bot disconnects to save data, and `!resume` reconnects while the ready audio plays, losing up to a second. HLS resumes exactly where it paused while the station still lists that file, at most ten files back, and stays that far behind live. If the station cannot be reached, the bot says so and the queue moves on.
- `!play --source radio <name>` finds a station by name:
  - [TuneIn](https://tunein.com) first. Only a station whose name contains every word you wrote plays, ignoring case, accents, spaces and punctuation (`groovesalad` matches Groove Salad). The bot uses the undocumented interfaces of TuneIn's apps, which may stop working.
  - [Radio Browser](https://www.radio-browser.info) when TuneIn has no such station or none plays. It also finds names written without accents, and plays the most played match among the stations that worked at its last check.
  - The bot tries up to three links per directory and five TuneIn stations, for at most a minute (TuneIn half of it), and checks their links like links from the chat. `!current` shows the name and homepage from the directory. The answers: `none of the radio stations found plays now`; `no radio station found`, also when TuneIn cannot be asked; and `the radio search is not available, try again later` when TuneIn found nothing and Radio Browser is down.
  - Radio is never the default source.
- A radio cannot be an event sound, as it never ends, so neither can a link to any other site.

**Search phrases** go to the service's search as you typed them, and the bot adds the **first result**.

- By default the bot searches for a **track** (`--track`).
- `--album` and `--playlist` add the whole album or playlist found, like its link, with the same song limit:
  - `--album` searches the albums of YouTube Music, and shows its songs as `artist - track`.
  - `--playlist` searches **public playlists** on YouTube and skips mixes.
  - SoundCloud, radio and local files have no album or playlist search. Add a SoundCloud set by its link.
- The search uses the **default source** (YouTube, unless the configuration changes it). `--source` picks another one:

| `--source` value | What it plays |
| --- | --- |
| `youtube` | YouTube / YouTube Music (default) |
| `soundcloud` | SoundCloud |
| `local` | Audio files in the bot's music directory, by their path |
| `radio` | Internet radio stations by their names, from TuneIn and Radio Browser |

With `--source local` the phrase is the path of a file inside the music directory, e.g. `!play --source local jazz/so what.flac`. A missing file, or a path that leads out of the directory, gives `no such file in the music directory`. Without a music directory the bot answers `the local source is disabled`.

After adding:

- When nothing plays, the song starts at once. Otherwise it goes to the **end of the queue**. A single song gets no reply.
- A playlist gets the number of songs added: `added 37 songs from Chill Evening`, or `added 500 of 731 songs from ...` over the limit.
- Searches run in the background, so you can keep sending commands. Songs keep the order of your commands, even when a later search finishes first.
- The queue has no length limit by default. When the administrator set one and the queue is full, the bot refuses `!play` at once. A playlist that fills it adds what fits and says how many songs that was.
- An unavailable track is reported and skipped. Several tracks failing for the same reason, like a missing music directory, get one message: `could not play 12 songs: <reason>`.

### `!search` and `!pick`

```text
!search [--source <source>] <search phrase>
!pick <number>
```

Examples:

```text
!search get lucky
!search --source soundcloud get lucky
!search --source radio jazz
!pick 2
```

`!search` lists numbered results from YouTube, SoundCloud or radio stations, by default from the default source. It refuses other sources (`!search looks only on YouTube, on SoundCloud and for radio stations`). A song shows its uploader and length, e.g. `1. Get Lucky (Daft Punk, 4:09)`, a station the format of its stream, e.g. `1. Jazz Radio (MP3 128 kbit/s)`. A live stream has no length.

- It lists 5 results by default, up to 10 if the administrator changes it. It finds only songs and stations: it refuses `--album`, `--playlist` and links, which go to `!play`.
- The bot does not check that each result plays. `!pick` looks the result up like a link, so a song the bot cannot play (unavailable, age-restricted, a SoundCloud preview, ...) is refused then, and picks keep the order of your commands. A station plays the first of its links that answers, or gives `this radio station does not play now`.
- Everyone has their own results. The bot forgets yours when a picked song reaches the queue, when you search again, or after 5 minutes. A result that cannot be added keeps the list, so you can pick another one.
- A new `!search` stops your previous one if it still runs. The results come where you sent the command: the channel or a private message.
- One `!pick` runs at a time (`your last pick is still being added`), and not before the search ends (`your search is still running, pick when its results come`). `!queue clear` stops a `!pick` being added, but keeps the list.
- `!pick` without a search gives `no search results, use !search first`. A number past the end gives `no result 7, the search found 5`.
- The bot keeps the results by your TeamSpeak identity. In the rare case the server does not tell it who you are, it refuses `!search`.

### `!pause`

Pauses the current song and keeps the queue.

### `!resume`

Continues the paused song. With nothing paused, it starts the next song in the queue, or replies that the queue is empty.

### `!next` / `!skip`

Skips the current song, also one still loading, and plays the next one. With an empty queue, playback stops.

### `!current`

Replies with the song playing now, its source and how far it has played, or `nothing is playing`. For example `Daft Punk - Get Lucky (YouTube, 1:23 / 6:09)`. The length after `/` shows when the source gives it: YouTube, SoundCloud and Twitch videos do, live streams and local files do not. A live Twitch channel or a radio shows `live` before the time. The time counts what the channel has heard, so it stands still during a pause (`..., paused)`) and while the bot reconnects.

The source is a BBCode link to the song's page (the Twitch channel or video, a station's homepage), which TS3 and TS6 open in the browser. Local files, stations without a homepage, and SoundCloud songs whose page the bot would not accept from the chat (such as a private track in a public set) have no link.

Songs show as `artist - track` when YouTube names the artist: for a link to a track it knows as music (e.g. from YouTube Music) and for the songs of an album. Otherwise, as for search results and other playlists, the bot shows the video title, which usually names the artist too. SoundCloud songs show the title the artist uploaded. `!queue` shows the same names.

## The queue

### `!queue [page]`

Shows the song playing now and the upcoming songs, numbered from 1. `!queue 2` shows the second page of a long queue. The numbers change only when a song starts, songs are added or removed, or a song that cannot play is skipped. In the last seconds of a song the bot already loads the next one, which still shows as `1.` and is reached by that number.

### `!queue remove <number>` / `<from>..<to>` / `last` / `<name>`

- `!queue remove 3` removes the song with that number in `!queue`. Removing the song already being loaded at the end of the current one is fine: the song after it follows, after a few seconds of loading for any source but local files.
- `!queue remove 2..5` removes songs 2 to 5. A range past the end of the queue, or from the bigger number, removes nothing and the bot says why.
- `!queue remove last` removes the song at the end, e.g. one you just added by mistake.
- `!queue remove get lucky` removes the song whose name contains `get lucky`, ignoring case, and answers with its full name, e.g. `removed: Daft Punk - Get Lucky`, so you can add it again. When several songs match, nothing is removed and the bot lists their numbers: `2 songs match, remove one by its number: 3, 7`.

A single number is always a position, also written as `#3`, `3.` or `+3`, and `last` alone, in any case, is always the last song (`!queue remove last christmas` searches by name). Several numbers, such as `!queue remove 1 2`, are refused. Removing by number or range gives no reply. The song playing now is never removed, not even by name: use `!next`.

### `!queue jump <number>`

Plays the song with that number and removes the songs before it. The current song stops at once, and the chosen one starts after a few seconds of loading for any source but local files. In the last seconds of a song, `!queue jump 1` is the same as `!next`. A paused bot starts playing. A number past the end changes nothing, and the bot says so.

### `!queue clear`

Stops the current song (also one still loading), empties the queue and stops an album or playlist still being added. To only skip the current song use `!next`, to only stop it `!pause`.

## The bot

### `!summon [number]`

Send `!summon` in a private message. A bot at home joins your channel. A bot busy in another channel says `I am busy`, unless you are an admin. If the server keeps it out of your channel (a password, a full channel), it says `I cannot join your channel`. In the channel chat `!summon` does nothing.

With more bots:

- A busy bot sends the first free one and names it: `MusicBot 2 is on its way`. When none is free, a bot that is joining the server comes once it is there. If it is not there within 30 seconds, or someone else summoned it first, you get `I cannot come now, try again`. Without such a bot the answer is `every bot is busy`, and an admin gets the bot they wrote to.
- `!summon 2` (or `!summon bot2`) brings that bot from `!bot list` when it is free. An admin of every bot can bring it from anywhere. A bot waiting off the server cannot be brought by its number: use `!summon` without one.
- No bot joins a channel that has another bot in it, and the answer names that bot.
- The bot that comes follows its own permissions, and tells someone blocked from it, or someone it cannot see, in a private message.

### `!bot list`

Shows every bot by the number `!summon` takes, its nickname while it is on the server, and whether it is `free` (at home, or off the server until it is needed), `busy` (in someone's channel) or `unavailable` (connecting, kicked or off for a while, refused by the server when needed, e.g. a full one, or off after it stopped too often).

Admins of every bot also see, in a private message, each bot's channel, its song and why it is unavailable. In the channel chat they get the short list.

### `!volume [0-100]`

Without a number, shows the volume. With one, sets it for everyone in the channel, heard at once; a `%` at the end is fine (`!volume 40%`).

The scale is logarithmic: 50 is clearly quieter than 100, and below about 20 it gets very quiet. Above the highest volume the administrator allows, the bot answers `the highest volume is <number>`. A restart resets the volume to the default, and the bot may change it on its own, e.g. back to the default when it returns home, or for its welcome sound.

### `!ping`

Replies `pong`: the bot is connected and reads the chat.

### `!config` (admins only)

Only admins, and only in a private message, so the channel does not see the settings.

```text
!config list
!config list events.on_idle
!config get events.on_idle.delay
!config set events.on_idle.delay 10m
!config set teamspeak.nickname Music Bot
!config reload
```

- `list` shows the sections, or with a section its keys and the sections inside it. The names are those of `config.toml`.
- `get` shows one setting, as `section.key`. `list` and `get` show the values the bot runs with: the nickname, the description and the disconnect message have the bot's number in place of `{id}` and one brace for `{{` and `}}`, while event texts show as written. To change such a text, start from the file.
- Secrets (passwords, the proxy) live in a separate file that the chat can neither show nor change.
- `set` changes one setting in the file and applies it like `reload`, keeping comments and layout. Quotes are optional for text (`Music Bot` or `"Music Bot"`, `10m` or `"10m"`). Lists and tables are written as in the file, `["Admin", 6]`, `{ channel = 22 }`, and one part of a table can be set alone: `events.on_idle.move_to.channel 22`. A value the bot would refuse at start leaves the file as it was. The answer says whether the setting applies now, after a restart, or not yet (settings marked `[unused]`). Paths to files and programs change only in the file, followed by `reload`. If the bot cannot write the file, the change lasts until the next restart or `reload`.
- Settings marked `[bot]` (nickname, description, home channel, volumes, events, queue, permissions, default source) may differ per bot, in its own file `bots/botN.toml` next to `config.toml`. `set` writes them there when the bot has such a file or there is more than one bot, otherwise to `config.toml`. An event setting copies the rest of its section into the bot's file, since a section there replaces the whole section of `config.toml`. `set --all` writes to `config.toml` for every bot and names the bots whose own files keep another value: remove the setting from such a file and `reload` to give the bot the shared value. A change of `config.toml` is checked against every bot's file, and the other bots apply it at once and log their answers.
- The admins of `admin_groups` in `config.toml` are admins of every bot. Admins named only in a bot's own file may set only that bot's `[bot]` settings, not shared ones or `set --all`. One `set` runs at a time across all bots.
- `reload` reads `config.toml` and the bot's own file again after editing them by hand, like `systemctl reload tsmusic`, and so do the other bots, which log their answers. `[live]` settings apply at once, `[restart]` ones such as the server address after a restart, and `[unused]` ones do nothing yet; the answer lists each kind. A file with an error keeps the current settings, and the answer says where the error is. The secrets file is not read again: a change there needs a restart.
