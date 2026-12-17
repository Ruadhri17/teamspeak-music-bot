# What the bot plays

For everyone who adds music with [`!play`](commands.md#play) or [`!search`](commands.md#search-and-pick). This page lists, for each service, which links play, what the bot refuses and what it answers.

## YouTube

- `youtube.com/watch?v=...`, `youtu.be/...`, `/shorts/...`, `/live/...` and `music.youtube.com/watch?v=...` add one video.
- `youtube.com/playlist?list=...` (also on `music.youtube.com`) adds the playlist, skipping private and deleted videos.
- A playlist longer than 100 videos starts playing after its first 100 are read, and the rest joins the queue a few seconds later. `!queue clear` stops the reading. If the rest cannot be read, the playlist ends there: `added 100 of 500 songs from ..., YouTube did not answer in time`.
- A video opened from a playlist (`watch?v=...&list=...`) adds **only that video**. To add the playlist, copy the link of the playlist page.
- **Mixes** (playlists starting with `RD`, made by YouTube while you listen) are not supported.
- Live streams play until you skip them. Streams and premieres that have not started yet are refused (`this stream or premiere has not started yet`) and left out of playlists.
- Age-restricted videos play only with the cookies of an account, see [Cookies](youtube.md#cookies).

## SoundCloud

- `soundcloud.com/<artist>/<track>` adds a track, `soundcloud.com/<artist>/sets/<name>` an album or playlist. Deleted or private tracks of a set are skipped, and the bot says how many songs it added: `added 2 of 3 songs from ...`.
- A long set starts playing after a few seconds, and the rest joins the queue as the bot reads it. Songs added later still come after the whole set, and `!queue clear` stops the reading. If a part cannot be read, the set ends there: `added 10 of 182 songs from ..., SoundCloud did not answer in time`.
- Short links from the app (`on.soundcloud.com/...`) work when they lead to a track or a set.
- Private links (`.../s-...`), profiles and other pages (`soundcloud.com/<artist>`, `/discover`) are refused.
- Refused tracks:
  - Go+ tracks that offer only a **30-second preview** (`only a 30-second preview of this track is available`). A track that is really 30 seconds long plays.
  - Tracks not available in the bot's country (`this track is not available in the bot's country`). In a set the bot finds out when the track's turn comes, says so and plays the next one.
  - Tracks without a stream the bot can play, e.g. with only the original upload (`SoundCloud offers no stream of this track the bot can play`).
  - Tracks offered only encrypted (DRM), common with record labels (`this track is protected by DRM, the bot cannot play it`).

  Preview and DRM tracks are also left out of sets and search results.

## Twitch

- `twitch.tv/<channel>` plays the live broadcast until it ends, the connection drops or you skip it. Add the channel again to keep listening. A channel that is not live is refused (`this channel is not live now`), also when it goes offline while it waits in the queue.
- `twitch.tv/videos/<number>` plays a past broadcast or an upload from its start, even with a time in the link (`?t=...`). A broadcast still running is refused (`this broadcast is still running, add its channel instead`).
- Links of the embedded player (`player.twitch.tv/?channel=...` or `?video=...`) work like the channel or video they show.
- Clips and other pages are refused (`Twitch clips are not supported, add a channel or a video by its link`). Twitch cannot be searched.
- After pausing a live channel, `!resume` plays the last half minute or so that Twitch keeps, then goes on live. The rest of the pause is missed.
- `!current` shows the title of the broadcast with the channel as the artist: `SomeChannel - Chill beats (Twitch, live 1:05)`.
- Ads play like the rest of the stream. During an ad Twitch also sends video, so the server downloads about 30 times more data, a few MB per ad.

## Internet radio

### Radio links

- Any `http://` or `https://` link not from the services above plays as a radio stream (Icecast or Shoutcast), such as the address a station gives for VLC. Without `http://` or `https://` the bot searches for the text instead.
- The link may be the stream or a `.pls` or `.m3u` playlist, whose first answering stream plays. Old Shoutcast servers (`ICY 200 OK`) work too.
- The bot connects only to public addresses. It refuses links to a private network (`192.168.x.x`, `10.x.x.x`, `localhost` and the like) or its own server, also through a redirect (`this link points to a private network`), web pages of other sites (`this link is not from a supported site or a radio stream`) and audio files (`this link is an audio file, not a radio stream`). A file that arrives faster than a radio is found out only when it starts.
- A link with a private token (`?token=...`) never reaches the chat or the log, and `!current` links to the station's homepage, not the stream. The channel still sees your `!play` message, so send it in a private message. The playlist is read on adding, so a short-lived token may expire in the queue.

### HLS streams

- HLS streams (`.m3u8`) play from the last three listed files. On adding, the bot fetches the first file, and refuses a station that refuses it (some serve only certain countries) with its answer, e.g. `the radio answered with status 403`. Later failed fetches are skipped.
- Of several qualities, the bot plays the smallest audio-only one not below `audio.bitrate` (more is lost on TeamSpeak), or else the best one. Unlabelled qualities count as audio-only up to 512 kbit/s. When all hold video, the separate audio plays, or else the smallest quality. A new `audio.bitrate` applies from the next station.
- HLS has no song titles, so `!current` shows only the station.
- Refused: encrypted streams (`this radio stream is encrypted, the bot cannot play it`), MP4 pieces or byte ranges (`this kind of HLS radio stream is not supported yet`), and a complete playlist, which is a recording (`this link is an audio file, not a radio stream`).

### Playing and pausing

- A station plays until you skip it, it ends the stream, the connection drops, or nothing arrives for 20 seconds (for HLS, three file lengths if longer). The bot says why (`the radio ended its stream`, `the radio connection dropped`, `the radio stopped sending`, or the failed HLS fetch) and the queue moves on. Add the station again to keep listening.
- `!current` shows the station's name and its current song if it sends one: `Some Radio: Artist - Title (radio, live 12:03)`. Without a name it shows the server; a name or song of only punctuation, like `-`, counts as none. The song may change up to half a minute before it is heard. Stations do not send their programme.
- Pausing does not stop the station. `!resume` plays the ready audio (up to about half a minute), then goes on live, and the rest of the pause is missed. About a minute into a pause (later with a bigger `audio.max_buffer`) the bot disconnects to save data, and `!resume` reconnects while the ready audio plays, losing up to a second. HLS resumes exactly where it paused while the station still lists that file, at most ten files back, and stays that far behind live. If the station cannot be reached, the bot says so and the queue moves on.

### Finding a station by name

`!play --source radio <name>` finds a station by its name in two directories:

- [TuneIn](https://tunein.com) first. Only a station whose name contains every word you wrote plays, ignoring case, accents, spaces and punctuation (`groovesalad` matches Groove Salad). The bot uses the undocumented interfaces of TuneIn's apps, which may stop working.
- [Radio Browser](https://www.radio-browser.info) when TuneIn has no such station or none plays. It also finds names written without accents, and plays the most played match among the stations that worked at its last check.

The bot tries up to three links per directory and five TuneIn stations, for at most a minute (TuneIn half of it), and checks their links like links from the chat. `!current` shows the name and homepage from the directory. The answers: `none of the radio stations found plays now`; `no radio station found`, also when TuneIn cannot be asked; and `the radio search is not available, try again later` when TuneIn found nothing and Radio Browser is down.

Radio is never the default source: a phrase without `--source radio` searches for a song.

## Local files

With `--source local` the phrase is the path of a file inside the music directory the bot administrator set up, e.g. `!play --source local jazz/so what.flac`. A missing file, or a path that leads out of the directory, gives `no such file in the music directory`. Without a music directory the bot answers `the local source is disabled`.

## How songs are named

`!current` and `!queue` show songs as `artist - track` when YouTube names the artist: for a link to a track it knows as music (e.g. from YouTube Music) and for the songs of an album. Otherwise, as for search results and other playlists, the bot shows the video title, which usually names the artist too. SoundCloud songs show the title the artist uploaded.
