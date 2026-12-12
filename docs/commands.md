# Controlling the music bot

> **Status:** the bot is under development. This guide describes the commands as designed; it will be updated as they are implemented.

The bot joins a TeamSpeak channel as a regular client and plays music into it. You control it by typing commands in the **channel chat** or by sending it a **private message** (double-click the bot to open a private chat).

Every command is one word after `!`, such as `!play`, `!pause` or `!queue`. The queue and the settings take more words after it: `!queue remove 3`, `!config get audio.bitrate`.

## Getting help

- `!help` lists every command with a short description.
- `!play help` explains the options of `!play`, `!queue help` the queue commands and `!config help` the settings commands. `--help` works instead of `help`, and a bare `!config` gives its list too. To search for a song called "help", write `!play --track help`.
- A command with a typo, such as `!paly`, gets the answer `unknown command, did you mean !play?`. Words that are not close to any of the bot's commands are ignored.
- A command that takes nothing after it, such as `!pause` or `!current`, answers extra words with its usage: `usage: !pause`.

## Getting the bot into your channel

- When idle, the bot waits in its **home channel**.
- **Anyone** can take the bot from its home channel to their own channel:
  - **drag it** to your channel (recommended; requires the matching server permissions), or
  - send it `!summon` in a **private message** and it will join your channel.
- While the bot is in someone else's channel, it is **busy**: people outside that channel cannot summon it or control it. Only admins can. Who may drag it is up to the server permissions, see below.
- When the service runs more bots, `!summon` sent to a busy bot brings a free one instead, and `!bot list` shows which bots are free. No bot joins a channel where another bot already is, and a bot dragged into one says so and goes back home. The home channel is the exception: the free bots wait there together, and a command typed in its channel chat reaches every bot there. Play music in another channel, or give each bot its own `home_channel`.
- When the bot joins a channel with people in it, it may play a **welcome** sound, depending on its setup. Songs you add meanwhile start right after it; a paused song is not interrupted.
- The bot leaves on its own and returns to its home channel when:
  - nothing has been playing for **10 minutes** (a paused song counts as nothing playing), or
  - it has been **alone** in the channel for **1 minute**.

  Before leaving, it may play a **goodbye** sound, which ends a paused song. While the goodbye plays:
  - adding or resuming a song, `!queue jump`, or `!next` with songs in the queue cancels the return, the bot stays;
  - a song asked for during the goodbye keeps the bot also when finding it takes longer than the sound: the bot waits for it, and leaves when nothing is found;
  - `!next` with an empty queue or `!queue clear` skips the goodbye, the bot leaves at once;
  - dragging the bot to another channel cancels the return.

  When the bot arrives home, however it got there, **the queue is cleared**. If the bot is left playing music to an empty home channel, it stops after 1 minute.

## Who can use commands

- **Users** in the **same channel** as the bot.
- **Admins** from anywhere on the server. Admins can also move the bot out of a channel where it is busy, and they are the only ones who can use `!config`.

Who counts as an admin is set in the bot configuration by **server group** (by name or ID). Members of chosen server groups can be **excluded**: they cannot control or summon the bot. Who may drag the bot to another channel is decided by the server permissions, not by the bot. Ask your server admin if you are unsure of your role.

Commands from other channels are rejected with a short message. `!help`, `!ping`, `!summon` and `!bot list` work from anywhere.

On the server chat the bots answer only `!summon` and `!bot list`, in a private message. Other commands there get a short hint to use the channel chat or a private message.

## Command overview

| Command | What it does |
| --- | --- |
| `!play <link>` | Adds whatever the link points to (a track, an album or a playlist). A link takes no flags |
| `!play <search phrase>` | Searches for a track and adds the first result |
| `!play --album <search phrase>` | Searches for an album and adds all its tracks |
| `!play --playlist <search phrase>` | Searches public playlists and adds all tracks of the first result |
| `!play --source <source> <search phrase>` | Searches the given source instead of the default one |
| `!search [--source <source>] <search phrase>` | Lists a few results of a search to choose from |
| `!pick <number>` | Adds the result with that number from your last `!search` |
| `!pause` | Pauses what is playing; the queue is kept |
| `!resume` | Resumes the paused song, or starts the next one in the queue |
| `!next` / `!skip` | Skips to the next song in the queue |
| `!current` | Shows the song that is playing now, its source as a link to its page and how far it has played |
| `!queue [page]` | Shows the current song and the numbered queue |
| `!queue remove <number>` | Removes the song with that number from the queue |
| `!queue remove <from>..<to>` | Removes the songs from one number to the other, both included |
| `!queue remove last` | Removes the last song in the queue |
| `!queue remove <name>` | Removes the one song whose name contains these words and says which one |
| `!queue jump <number>` | Skips to the song with that number and removes the songs before it |
| `!queue clear` | Stops the current song and empties the whole queue |
| `!summon [number]` | *(private message)* Brings the bot, or another free one, or the bot of that number, to your channel |
| `!bot list` | Shows every bot and whether it is free |
| `!volume [0-100]` | Shows the volume, or sets it for everything played |
| `!ping` | Checks that the bot answers |
| `!config list [section]` | *(admins only, private message)* Lists the bot settings |
| `!config get <key>` | *(admins only, private message)* Shows one setting |
| `!config set [--all] <key> <value>` | *(admins only, private message)* Changes a bot setting and saves it |
| `!config reload` | *(admins only, private message)* Reloads settings after editing `config.toml` by hand |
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
!play https://www.youtube.com/playlist?list=<id>
!play https://www.twitch.tv/<channel>
!play get lucky
!play daft punk get lucky
!play --album random access memories
!play --playlist chill evening
!play --source youtube get lucky daft punk
!play --source soundcloud get lucky
!play --source radio groove salad
!play https://soundcloud.com/<artist>/sets/<name>
!play https://www.twitch.tv/<channel>
!play https://stream.example.com/live.mp3
```

**Links** work for everything. The bot recognizes the service and whether the link points to a track, an album or a playlist. A link takes no flags: it already says where it is from and what it points to, so the bot refuses a link given with `--source`, `--track`, `--album` or `--playlist`, before or after it (`flags are only for search phrases, add a link without them`). An album or playlist link adds all its tracks in the original order.

YouTube links:

- `youtube.com/watch?v=...`, `youtu.be/...`, `/shorts/...`, `/live/...` and `music.youtube.com/watch?v=...` add one video.
- `youtube.com/playlist?list=...` (also on `music.youtube.com`) adds the whole playlist. Private and deleted videos are skipped.
- A video opened from a playlist (`watch?v=...&list=...`) adds **only that video**, so you don't get a whole playlist by accident. To add the playlist, open it and copy the link of the playlist page.
- YouTube **mixes** (playlists starting with `RD`, made by YouTube while you listen) are not supported. Add a single video or a regular playlist instead.
- One playlist link adds at most **500** songs by default (the bot administrator may change the limit). The rest of the playlist is left out.
- Live streams play until you skip them with `!next`. Scheduled streams and premieres that have not started yet are refused (`this stream or premiere has not started yet`) and left out of playlists.

SoundCloud links:

- `soundcloud.com/<artist>/<track>` adds one track.
- `soundcloud.com/<artist>/sets/<name>` adds the whole album or playlist, with the same limit of songs as on YouTube. Tracks of the set that SoundCloud does not give out (deleted or private ones) are skipped, and the bot says how many songs it added, e.g. `added 2 of 3 songs from ...`.
- A long set is read in parts: its first songs start playing after a few seconds, and the rest join the queue as the bot reads them. Songs added after the set still come after the whole set. `!queue clear` stops the reading too. If a later part cannot be read, the set ends there and the bot says how many songs it added and why it stopped, e.g. `added 10 of 182 songs from ..., SoundCloud did not answer in time`.
- Short links from the SoundCloud app (`on.soundcloud.com/...`) work too, when they lead to a track or a set. A short link to a profile is refused like the profile itself.
- Private links (with a secret token, `.../s-...`) are refused. Links to a profile or another page of the site (`soundcloud.com/<artist>`, `/discover`, ...) are refused too, they are not a track or a set.
- Tracks for SoundCloud Go+ subscribers only offer a **30-second preview**. The bot refuses such a track (`only a 30-second preview of this track is available`) and leaves it out of a set and of search results. A track that is really 30 seconds long plays.
- Tracks the artist made unavailable in the bot's country are refused (`this track is not available in the bot's country`). In a set the bot finds out only when the track's turn comes: it says so and plays the next one.
- Tracks without a stream the bot can play, for example with only the original upload, are refused (`SoundCloud offers no stream of this track the bot can play`).
- Tracks that SoundCloud gives out only encrypted (DRM), common with record labels, are refused (`this track is protected by DRM, the bot cannot play it`). They are left out of a set and of search results.

Twitch links:

- `twitch.tv/<channel>` plays what the channel broadcasts now, only its sound. It plays until the broadcast ends, then the queue moves on, or until you skip it with `!next`. A connection that drops ends it the same way, add the channel again to go on listening. A channel that is not live is refused (`this channel is not live now`), also when it goes offline while it waits in the queue.
- `twitch.tv/videos/<number>` plays a past broadcast or an upload from its start, also when the link has a time in it (`?t=...`). A video of a broadcast that is still running is refused (`this broadcast is still running, add its channel instead`): Twitch would only give its live end.
- Links of the embedded player (`player.twitch.tv/?channel=...` or `?video=...`) work like the channel or the video they show.
- Pausing a live channel does not stop the broadcast. After `!resume` the bot plays the last half minute or so that Twitch keeps, then goes on live, the rest of the pause is missed.
- `!current` shows the title the streamer gave the broadcast, with the channel as the artist, and `live` before the time for a live channel, e.g. `SomeChannel - Chill beats (Twitch, live 1:05)`.
- Twitch puts ads into the stream for viewers without a subscription. The bot plays them like the rest of the stream. During an ad Twitch sends video along with the sound, so the bot's server downloads about 30 times more data than for the stream itself, a few MB per ad.
- Clips (`clips.twitch.tv/...`) are refused (`Twitch clips are not supported, add a channel or a video by its link`), other pages of the site too. Twitch has no search in the bot (`--source twitch` says so), add a channel or a video by its link.
- A live channel cannot be the sound of an event, it would never end. A video can.

Internet radio:

- Any other `http://` or `https://` link is taken as an internet radio stream (Icecast or Shoutcast), for example the address a station gives for its player or for VLC. Write the link with `https://` or `http://`, without it the bot searches for the text instead.
- The link may point to the stream itself or to a playlist of it (`.pls` or `.m3u`). The first stream of the playlist that answers plays, a station often lists a few mirrors. Old Shoutcast servers, which answer `ICY 200 OK` in place of `HTTP/1.1 200 OK`, play like any other.
- HLS streams (`.m3u8`, a playlist the station renews every few seconds) play too. The bot fetches the files the playlist lists one after another, starting with the last three, as HLS players do. When the station is added the bot also asks for the first file it would play, a station that does not give it to the bot (some give theirs only in some countries) is refused with its answer, e.g. `the radio answered with status 403`. When the station offers a few qualities, the smallest one of sound alone that is not below `audio.bitrate` plays, the bitrate the bot sends to TeamSpeak (more would be lost there anyway), or the best one when none reaches it. A quality that does not say what it holds counts as sound alone up to 512 kbit/s, above it as video. When all of them hold video, the station's separate audio plays, else the smallest one. The quality is chosen when the station starts playing, so a change of `audio.bitrate` counts from the next station you play. A file or a look at the playlist that fails is left for the next look, the station fails only when nothing comes for as long as below. HLS has no song in the stream, `!current` shows only the name of the station. Some HLS streams are refused:
  - encrypted ones (`this radio stream is encrypted, the bot cannot play it`), the bot plays no protected content,
  - ones made of MP4 pieces or of byte ranges of one file (`this kind of HLS radio stream is not supported yet`),
  - a playlist that is complete, a recording and not a live station (`this link is an audio file, not a radio stream`).
- The stream plays until you skip it with `!next`. When the station ends it, the connection drops or the stream sends nothing for 20 seconds (for HLS: no new sound for 20 seconds, or for three times the length of one file when that is longer, and when a file or the playlist failed meanwhile, the bot says that failure instead), the bot says so (`the radio ended its stream`, `the radio connection dropped`, `the radio stopped sending`) and the queue moves on. Add the station again to go on listening.
- `!current` shows the name the station gives itself, and the song it plays now when the station sends it, e.g. `Some Radio: Artist - Title (radio, live 12:03)`. A station that sends no song shows only its name, one without a name shows the name of its server. A name or a song of only punctuation, like `-`, counts as none. The programme is not shown, stations do not send it in the stream. The song changes in `!current` up to half a minute before it is heard: the station sends the song ahead of the audio the bot keeps ready.
- The bot only connects to public addresses on the internet. A link to a private network (`192.168.x.x`, `10.x.x.x`, `localhost` and the like) or to the bot's own server, also through a redirect, is refused (`this link points to a private network`). Links to web pages of other sites are refused (`this link is not from a supported site or a radio stream`), and so are audio files (`this link is an audio file, not a radio stream`), also one that comes faster than a radio sends, which is found out only when it starts.
- A link may contain a private token of your account at the station (`?token=...`). The bot never writes the link to the chat or to its log, only the name of the server goes to the log. `!current` links to the homepage the station gives, never to the stream. Your own `!play` message with the link is still seen by everyone in the channel, send it in a private message to the bot to keep the token to yourself.
- A playlist is read when the station is added. A link that holds a token valid for a short time may stop working while it waits in the queue.
- Pausing a radio does not stop the station. After `!resume` the bot plays what it had ready (up to about half a minute), then goes on live, the rest of the pause is missed. During a longer pause the bot disconnects from the station, half a minute after its buffer is full, which is about a minute into the pause with the default `audio.max_buffer` and later with a bigger one. A long pause then costs no data. After `!resume` the bot plays what it had ready and meanwhile connects again. Where the two connections meet up to a second of sound may be lost. An HLS station goes on exactly where the pause began, with nothing lost, while the station still lists that file and it is at most ten files back, so it stays behind live by the pause, otherwise it goes on live. If the station cannot be reached at that moment, the bot says so and the queue moves on.
- `!play --source radio <name>` finds a station by its name, e.g. `!play --source radio groove salad`. The bot looks in two directories of stations:
  - [TuneIn](https://tunein.com) first, the richer one. When it does not know a name, its search gives stations with other names, so only a station whose name contains every word you wrote plays. Letter case, accents, spaces and punctuation do not count: `antyradio` finds Anty Radio and `radio-zet` finds Radio ZET. Some stations are not on TuneIn or cannot be played through it, those come from Radio Browser. The bot uses the interfaces TuneIn's own apps use, which have no documentation, so they may change or stop working at any time, then only Radio Browser is left.
  - [Radio Browser](https://www.radio-browser.info) after, a public database of stations, when TuneIn has no such station or none of its links plays. It also finds names written without accents. The most played station whose name contains the phrase plays, among those that worked when Radio Browser last checked them.
  - `!current` then shows the name and the homepage the directory lists. When a link does not answer, the next one plays, at most three in each directory and five stations in TuneIn. The whole search takes at most a minute, TuneIn at most half of it. When none of them plays, the bot says `none of the radio stations found plays now`. Nothing found is `no radio station found`, also when TuneIn cannot be asked. Radio Browser down while TuneIn found no station is `the radio search is not available, try again later`.
  - Anyone can add a station to these directories, so the bot checks their links like links on the chat. A search is never a default source, a phrase without `--source radio` searches for a song.
- A radio cannot be the sound of an event, it would never end, so the sound of an event cannot be a link of another site at all.

**Search phrases** are free text, passed to the service's search just as you typed them. You can write the title alone, the artist and the title, the title and the artist, and so on. The bot adds the **first result**.

- By default the bot searches for a **track** (`--track`).
- Use `--album` or `--playlist` to search for an album or a playlist instead. The whole album or playlist is added, like a link to it, with the same limit of songs.
  - `--album` searches the albums of YouTube Music. Its songs are shown as `artist - track`, e.g. `Daft Punk - Give Life Back to Music`.
  - `--playlist` searches **public playlists** on YouTube. YouTube mixes in the results are skipped.
  - The local source has no albums or playlists yet.
  - SoundCloud searches only tracks. Add a SoundCloud album or playlist by its link.
  - The radio search finds stations, not albums or playlists.
- The search uses the **default source** (YouTube, unless changed in the configuration). Use `--source` to pick another one:

| `--source` value | What it plays |
| --- | --- |
| `youtube` | YouTube / YouTube Music (default) |
| `soundcloud` | SoundCloud |
| `local` | Audio files stored on the bot's server |
| `radio` | Internet radio stations by their names, from TuneIn and Radio Browser |

After adding:

- If nothing is playing, the song starts immediately. Otherwise it goes to the **end of the queue**. Adding a single song gives no reply, the bot only answers when something goes wrong.
- After a playlist the bot says how many songs it added, e.g. `added 37 songs from Chill Evening`, or `added 500 of 731 songs from ...` when part of the playlist was over the limit.
- Searching and adding happen in the background, so you can keep using commands in the meantime. Songs keep the order of your commands, even when a later search finishes first.
- If the queue fills up in the middle of a playlist, the bot adds what fits and tells you how many songs that was.
- If a track is unavailable, the bot says so and moves on to the next one. Several tracks that fail at once for the same reason, like a music directory that is gone, are told in one message: `could not play 12 songs: <reason>`.
- The queue has no length limit by default (the bot administrator may set one). When the queue is full, `!play` is refused right away.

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

`!search` shows a numbered list of results instead of adding the first one like `!play`, so you can choose. YouTube, SoundCloud and radio stations can be searched, with the default source when `--source` is not given. Other sources are refused (`!search looks only on YouTube, on SoundCloud and for radio stations`). Each song shows who uploaded it and how long it is, e.g. `1. Get Lucky (Daft Punk, 4:09)`, and each station the format of its stream, e.g. `1. Jazz Radio (MP3 128 kbit/s)`. A live stream has no length.

- `!search` lists 5 results by default (the bot administrator may change it, at most 10). It finds songs and radio stations only, so `--track` changes nothing, and `--album` or `--playlist` are refused: add an album or a playlist with `!play`. A link is refused too, add it with `!play`.
- `!search` only lists what the service found, it does not check that each result plays. `!pick <number>` looks the result up like a link given to `!play`, so a song the bot cannot play (unavailable, age-restricted, only a SoundCloud preview, ...) is refused then. A station plays the first of its links that answers, or gives `this radio station does not play now`. Songs keep the order of the commands, like after `!play`.
- The results belong to the person who searched, everyone has their own. They are forgotten when a picked song reaches the queue, when you search again and after 5 minutes. A result that cannot be added (unavailable, or the queue is full) does not end the list, so you can pick another one.
- One `!pick` from a list at a time: another one while it is being added gives `your last pick is still being added`. `!pick` while your `!search` still runs gives `your search is still running, pick when its results come`.
- A new `!search` while your previous one still runs stops the previous one. The results come where you sent the command: on the channel, or in a private message to you.
- `!queue clear` stops a `!pick` that is still being added, the list stays.
- The bot keeps the results by the identity of your TeamSpeak client. In the rare case the server does not tell the bot who you are, `!search` is refused.
- `!pick` without a search gives `no search results, use !search first`, a number past the list gives `no result 7, the search found 5`.

### `!pause`

Pauses the current song and keeps the queue.

### `!resume`

Continues the paused song from where it stopped. If no song is paused, it starts the next song in the queue. If the queue is empty too, the bot replies that the queue is empty.

### `!next` / `!skip`

Both commands do the same thing: they skip the current song, including one that is still loading, and play the next one. If the queue is empty, playback stops.

### `!current`

Replies with the name of the song that is playing now, where it comes from and how far it has played, or `nothing is playing`. For example `Daft Punk - Get Lucky (YouTube, 1:23 / 6:09)`. The length after `/` is shown when the source gives it: YouTube, SoundCloud and Twitch videos do, a live stream and a local file do not. A live Twitch channel and a radio show `live` before the time, a radio also shows the song it plays now after its name. The time is what the channel has heard, so it stands still while the song is paused (`..., paused)`) and while the bot reconnects.

The name of the source is a link to the page of the song (the channel or the video on Twitch, the homepage of a radio station), which opens in the browser when clicked in TS3 and TS6. The bot sends it as BBCode, for example `[url=https://www.youtube.com/watch?v=5NV6Rdv1a3I]YouTube[/url]`. A local file and a station that gives no homepage have no link. A SoundCloud song is linked when yt-dlp gave the address of its page and the bot accepts it as the link of a track, as it would from the chat. Otherwise, for example for a private track inside a public set, its source is shown without a link.

Songs are shown as `artist - track` when YouTube names the artist, which it does for a link to a track it knows as music (for example from YouTube Music). Otherwise the bot shows the title of the video as it is, which usually names the artist too. The songs of an album (`--album`, or a link to an album playlist) are shown as `artist - track` too. Songs added by a search phrase or from any other playlist show the title, YouTube does not name the artist there. SoundCloud songs always show the title as the artist uploaded it. `!queue` shows the same names.

## The queue

### `!queue [page]`

Shows the song that is playing now and the upcoming songs, numbered from 1. A long queue is split into pages: `!queue 2` shows the second page. The numbers change only when the next song starts playing, when songs are added or removed, or when a song that cannot be played is skipped. In the last seconds of a song the next one is already being prepared, it still shows as `1.` and every command reaches it by that number.

### `!queue remove <number>` / `<from>..<to>` / `last` / `<name>`

Removes the song with the given number, as shown by `!queue`. In the last seconds of a song this works for the song already being prepared too: the song playing now ends as usual and the one after the removed song follows, a song from YouTube, SoundCloud, Twitch or a radio after a few seconds of loading. `!queue remove 2..5` removes the songs from 2 to 5, both included. A range that goes past the end of the queue, or starts at the bigger number, removes nothing and the bot says why. `!queue remove last` removes the song at the end of the queue, for example one you have just added by mistake, without looking up its number.

`!queue remove get lucky` removes the song whose name contains `get lucky`, in any case, and the bot answers with its full name, e.g. `removed: Daft Punk - Get Lucky`, so a song picked by mistake can be added again. When several songs match, nothing is removed and the bot lists their numbers, e.g. `2 songs match, remove one by its number: 3, 7`. A single word that is a number is always a position, also written as `#3`, `3.` or `+3`. `last` alone, in any case, is always the last song: `!queue remove last christmas` searches for the name. Several numbers, such as `!queue remove 1 2`, are refused, use a range or remove one song at a time. Removing by number or range is silent, `!queue` shows the result.

To skip the song that is playing now, use `!next`. Removing by name does not reach it either.

### `!queue jump <number>`

Skips to the song with the given number, as shown by `!queue`, and plays it. The song playing now stops at once, a song from YouTube, SoundCloud, Twitch or a radio starts after a few seconds of loading, and the songs before the chosen one leave the queue. In the last seconds of a song, `!queue jump 1` is the same as `!next`: the song is ready and starts at once. A paused bot starts playing. A number past the end of the queue changes nothing and the bot says so. The command takes a number only.

### `!queue clear`

Clears everything: it stops the current song (including one that is still loading), removes all songs from the queue and stops an album or playlist that is still being added.

To only skip the current song use `!next`; to only stop it use `!pause`.

## The bot

### `!summon [number]`

Send `!summon` to the bot in a private message. If the bot is in its home channel, it joins your channel. If it is busy in another channel, it says `I am busy`, unless you are an admin. If the server does not let it into your channel (a password, a full channel), it says `I cannot join your channel`. Sent in the channel chat it does nothing: you are already in the bot's channel.

When the service runs more bots:
- a busy bot sends the first free one and names it by its nickname, e.g. `MusicBot 2 is on its way`. When none is free, a bot that is joining the server comes once it is there. If it does not get there within 30 seconds, or someone else summoned it first, it tells you `I cannot come now, try again`. Without such a bot it says `every bot is busy`, and an admin gets the bot they wrote to;
- `!summon 2` brings the bot with that number from `!bot list` when it is free, or from anywhere for an admin of every bot (`!summon bot2` works too). A bot the service keeps off the server until it is needed cannot be brought by its number, `!summon` without a number brings a free bot;
- no bot joins a channel where another bot already is, the answer says which one is there;
- the bot that comes follows its own permissions: someone excluded from it is told so in a private message, and so is someone it cannot see.

### `!bot list`

Shows every bot of the service by its number, with its nickname while it is on the server, and whether it is `free` (at home, or off the server until it is needed, see `fleet.ready`), `busy` (in someone's channel) or `unavailable` (connecting, kicked or off the server for a while, not let on by the server when it was needed, e.g. a full server, or off after it stopped too often). The number is the one for `!summon`.

Admins of every bot also see, in a private message, the channel of each bot, the song it plays or has paused, and why it is unavailable. In the channel chat they get the short list, as everyone there reads it.

### `!volume [0-100]`

Without a number, the bot replies with the current volume. With a number, it sets the volume for all songs, for everyone in the channel; a `%` at the end is fine (`!volume 40%`). The change is heard right away, also in the middle of a song.

The scale is logarithmic, like most volume controls: 50 is clearly quieter than 100, and below about 20 it gets very quiet. The bot administrator may set a highest allowed volume. The volume goes back to the default when the bot restarts. Depending on its setup, the bot may also change the volume by itself, for example back to the default when it returns home, or for its welcome sound.

### `!ping`

The bot replies `pong`. Use it to check that the bot is connected and reads the chat.

### `!config` (admins only)

The bot accepts these commands only from admins, and only in a private message, so that settings are not shown to the whole channel.

```text
!config list
!config list events.on_idle
!config get events.on_idle.delay
!config set events.on_idle.delay 10m
!config set teamspeak.nickname Music Bot
!config reload
```

- `list` shows the settings of the running bot: without a section the sections, with one its keys and the sections inside it. These are the same names as in the bot's `config.toml` file.
- `get` shows the value of one setting, given as `section.key`. Like `list`, it shows the values the bot runs with: the nickname and description of `[teamspeak]` and the disconnect message show the number of the bot in place of `{id}` and one brace for `{{` and `}}`, the texts of events show as written. To change such a text, start from the file, not from what `get` shows.
- Secrets (passwords, the proxy) are not part of these settings. They are kept in a separate, protected file and cannot be viewed or changed from the chat.
- `set` changes one setting in the config file and applies it like `reload`. Comments and the layout of the file stay as they were. Write the value as in the file, or just the text: `Music Bot` and `"Music Bot"` are the same, and so are `10m` and `"10m"`. Lists and tables are written as in the file: `["Admin", 6]`, `{ channel = 22 }`. A part of a table can be set on its own: `events.on_idle.move_to.channel 22`. A value the bot would not accept at start is refused, the file stays as it was. The answer says whether the setting applies now or after a restart, or that the bot does not use it yet (settings marked `[unused]`). Paths to files and programs (the ffmpeg and yt-dlp programs, sounds, the music folder, the cookie and identity files) can only be changed in the file by hand, followed by `reload`. If the bot cannot write the file, the change still applies to the running bot, but the next restart or `reload` brings back the file.
- A bot may have its own file, `bots/bot1.toml` next to `config.toml`, with its own values of the settings marked `[bot]`: its nickname, description and home channel, its volumes, events, queue, permissions and default source. `set` writes such a setting to the bot's own file when it has one or there is more than one bot (`fleet.bots`), and to `config.toml` otherwise. An event setting brings the rest of its event section from `config.toml` along, as an event section in the bot's file replaces the whole section of `config.toml`. `set --all` writes the setting to `config.toml` for every bot and names the bots whose own files keep their own value. To give a bot the shared value back, remove the setting from its file and `reload`. A change of `config.toml` is checked with the file of every bot, so it cannot stop one of them, and the other bots read it at once, their answers go to the log.
- With more bots, the admins of `admin_groups` in `config.toml` are admins of every bot. The admins named only in a bot's own file may set only that bot's settings: settings shared by all bots and `set --all` need a group of `admin_groups` in `config.toml`. One `set` runs at a time across all bots.
- `reload` reads `config.toml` and the bot's own file again after you have edited them by hand, like `systemctl reload tsmusic` on the server. The other bots read their files again too, their answers go to the log. Settings marked `[live]` in the file apply at once. Settings marked `[restart]`, such as the server address, keep their running value until the bot restarts. Settings marked `[unused]` are kept but do nothing yet. The answer lists each kind. If the file has an error, the bot keeps its current settings and tells you where the error is. The secrets file is not read again, a change there needs a restart.
