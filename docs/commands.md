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
- In someone's channel the bot is **busy**: only the users in that channel and admins control it, and only admins can summon it away. The server permissions decide who may drag it.
- With more bots, `!summon` sent to a busy bot brings a free one. A bot dragged into a channel with another bot says so and goes home. Free bots share the home channel, where a command reaches all of them: play music elsewhere, or give each bot its own `home_channel`.
- By default the bot goes home after **10 minutes** with nothing playing (a paused song counts as nothing) or **1 minute alone** in the channel, and arriving home **clears the queue**. It may play a welcome sound when it joins you and a goodbye sound before it leaves; adding a song during the goodbye keeps it. The bot administrator sets all this up, see [Welcome and goodbye](config.md#welcome-and-goodbye).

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
| `!search [--track \| --album \| --playlist] [--source <source>] <search phrase>` | Lists a few results to choose from |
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

A link that is not from YouTube, SoundCloud or Twitch plays as an internet radio. [What the bot plays](sources.md) lists, for each service, which links work, what the bot refuses and what it answers.

**Search phrases** go to the service's search as you typed them, and the bot adds the **first result**. On YouTube that is the first video that can play: channels, playlists and premieres that have not started are skipped.

- By default the bot searches for a **track** (`--track`).
- `--album` and `--playlist` add the whole album or playlist found, like its link, with the same song limit:
  - `--album` searches the albums of YouTube Music, and shows its songs as `artist - track`.
  - `--playlist` searches **public playlists** on YouTube and skips mixes and channels.
  - SoundCloud, radio and local files have no album or playlist search. Add a SoundCloud set by its link.
- The search uses the **default source** (YouTube, unless the configuration changes it). `--source` picks another one:

| `--source` value | What it plays |
| --- | --- |
| `youtube` | YouTube / YouTube Music (default) |
| `soundcloud` | SoundCloud |
| `local` | Audio files in the bot's music directory, by their path |
| `radio` | Internet radio stations by their names, from TuneIn and Radio Browser |

With `--source local` the phrase is a file path, see [Local files](sources.md#local-files). For `--source radio`, see [Finding a station by name](sources.md#finding-a-station-by-name).

After adding:

- When nothing plays, the song starts at once. Otherwise it goes to the **end of the queue**. A single song gets no reply.
- A playlist gets the number of songs added: `added 37 songs from Chill Evening`, or `added 500 of 731 songs from ...` over the limit.
- Searches run in the background, so you can keep sending commands. Songs keep the order of your commands, even when a later search finishes first.
- The queue has no length limit by default. When the administrator set one and the queue is full, the bot refuses `!play` at once. A playlist that fills it adds what fits and says how many songs that was.
- An unavailable track is reported and skipped. Several tracks failing for the same reason, like a missing music directory, get one message: `could not play 12 songs: <reason>`.

### `!search` and `!pick`

```text
!search [--track | --album | --playlist] [--source <source>] <search phrase>
!pick <number>
```

Examples:

```text
!search get lucky
!search --album random access memories
!search --playlist chill evening
!search --source soundcloud get lucky
!search --source radio jazz
!pick 2
```

`!search` lists numbered results from YouTube, SoundCloud or radio stations, by default from the default source. It refuses other sources (`!search looks only on YouTube, on SoundCloud and for radio stations`). The flags are the ones of [`!play`](#play), and a link is refused, it goes to `!play`.

- A song shows its uploader and length, e.g. `1. Get Lucky (Daft Punk, 4:09)`. A live stream has no length.
- A station shows the format of its stream, e.g. `1. Jazz Radio (MP3 128 kbit/s)`.
- `--album` lists albums of YouTube Music with their artists and song counts, e.g. `1. Random Access Memories (Daft Punk, 13 songs)`. The artist is the one of the first song, so a compilation shows its first performer. It takes a few seconds longer: the search gives only the albums, the bot then reads each of them.
- `--playlist` lists public playlists of YouTube with their channels, e.g. `1. Chill Evening (Redlist)`. It skips mixes and channels, so the list can be shorter.
- Albums and playlists are only on YouTube (`!search finds albums and playlists only on YouTube`).
- `!pick` of an album or a playlist adds all its songs, like `!play --album`, with the same song limit.
- It lists at most 5 results by default, up to 10 if the administrator changes it.
- The bot does not check that each result plays. `!pick` looks the result up like a link, so a song the bot cannot play (unavailable, age-restricted, a SoundCloud preview, ...) is refused then, and picks keep the order of your commands. A station plays the first of its links that answers, or gives `this radio station does not play now`.
- Everyone has their own results. The bot forgets yours when what you picked reaches the queue, when you search again, or after 5 minutes. A result that cannot be added keeps the list, so you can pick another one.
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

Why a song shows as `artist - track` or as its title: [How songs are named](sources.md#how-songs-are-named).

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
- With more bots, `set` may write to the bot's own file, and `set --all` sets a value for every bot, see [Each bot's own file](fleet.md#each-bots-own-file) and [Admins](fleet.md#admins).
- `reload` reads `config.toml` and the bot's own file again after editing them by hand, like `systemctl reload tsmusic`, and so do the other bots, which log their answers. The answer lists which settings apply at once, which after a restart, such as the server address, and which do nothing yet (see the [tags](config.md#how-settings-work)). A file with an error keeps the current settings, and the answer says where the error is. The secrets file is not read again: a change there needs a restart.
