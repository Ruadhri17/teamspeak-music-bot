# YouTube on a server

For the administrator of the server the bot runs on.

YouTube often blocks the addresses of data centers, so a bot on a VPS may fail where it works at home. The chat then says `YouTube asks to sign in to confirm this is not a bot`, and `tsmusic yt-check` fails on every path. Two things help:

- [A proxy](#a-proxy) gives yt-dlp another address, e.g. through a VPN. The bot then plays without an account and with its fast default client.
- [Cookies](#cookies) of a YouTube account, which are also the only way to play age-restricted videos.

Both apply to YouTube only: SoundCloud gets neither this proxy nor the cookies. A proxy set for the whole system (`https_proxy` in the service's environment) still applies to yt-dlp, for SoundCloud too.

With more bots, all share the address, the proxy and the cookies, so YouTube sees them as one and blocks a server sooner.

## A proxy

Only yt-dlp goes through the proxy, both the lookups and the audio. TeamSpeak keeps its direct connection, and so does the bot when it fetches the picture of a song for the avatar.

1. Run a proxy that leads out through the VPN, listening only on `127.0.0.1`, e.g. WireGuard exposed as a local SOCKS5 proxy with wireproxy, or the HTTP proxy of the gluetun container.
2. Add it to `/etc/tsmusic/secrets.toml`, or with `sudo tsmusic secrets edit` when the secrets are encrypted (the service then ignores a plain file):

   ```toml
   [youtube]
   proxy = "socks5h://127.0.0.1:1080"
   ```

   The schemes are `socks5h`, `socks5`, `socks4a`, `socks4`, `http` and `https`. Prefer `socks5h`, which sends DNS through the VPN too. A user name and password go into the URL, `socks5h://user:password@host:1080`, percent-encoded (`@` as `%40`). Live streams play only through an `http://` proxy, see below.
3. Check it. Under `network`, `yt-check` shows the proxy without the password, and the paths should work:

   ```sh
   sudo tsmusic yt-check "daft punk get lucky"
   ```

   Started as root, the check runs again through systemd as the bot's user, with the service's secrets (encrypted ones too) and its view of `/home` and `/tmp`. Without systemd, run it as the bot's user: `sudo -u tsmusic tsmusic yt-check "daft punk get lucky"`.

4. Restart the bot, which reads the secrets only at start: `sudo systemctl restart tsmusic`

How the bot uses the proxy:

- The URL lives in `secrets.toml` because it may carry a password. A URL the bot cannot use stops it at start, and the error names the line, not the value.
- yt-dlp gets it in its environment (`all_proxy`, `https_proxy`, `http_proxy`), not in its arguments, which every user can see with `ps`. The log shows only the scheme, host and port, and the password is cut out of yt-dlp's errors.
- yt-dlp downloads the audio itself, through the proxy, because YouTube ties a stream to the address that asked for it.
- Live streams are the exception: yt-dlp hands them to ffmpeg, which uses only an `http://` proxy and otherwise connects directly. So with any other scheme, the bot refuses live streams (`live streams cannot play through the proxy`) and leaves them out of playlists rather than bypass the proxy.
- When the proxy is down, every song fails and the log shows `yt-dlp lookup failed` with `Connection refused`.

## Cookies

The cookies of a signed-in YouTube account help when:

- **YouTube blocks the server** and there is no proxy.
- **A video is age-restricted.** It needs an account with a confirmed age. Without one the bot answers `this video is age-restricted`.

> **Use a separate Google account.** YouTube may block an account used by a bot, for a while or for good. The cookie file gives full access to the account, so keep it as private as `secrets.toml`.

### Exporting the cookies

Follow [Exporting YouTube cookies](https://github.com/yt-dlp/yt-dlp/wiki/Extractors#exporting-youtube-cookies) in the yt-dlp wiki. In short: sign in to YouTube in a private browser window, export the `youtube.com` cookies with an extension listed in [How do I pass cookies to yt-dlp?](https://github.com/yt-dlp/yt-dlp/wiki/FAQ#how-do-i-pass-cookies-to-yt-dlp), then close the window and never open that session again: YouTube changes the cookies of an open session, and the exported ones stop working.

The file must be in the Netscape format, with the first line `# Netscape HTTP Cookie File` or `# HTTP Cookie File`.

### Setting up the bot

1. Copy the file next to the config, private to the bot:

   ```sh
   sudo install -o tsmusic -g tsmusic -m 600 cookies.txt /etc/tsmusic/youtube-cookies.txt
   ```

   Then delete the exported file from your computer and anywhere you copied it through.
2. In `/etc/tsmusic/config.toml` (a relative path is relative to the config file):

   ```toml
   [sources.youtube]
   player_clients = []
   cookies_file = "youtube-cookies.txt"
   ```

   `player_clients = []` matters on a blocked server: the preferred clients take no cookies, so without it every song would first fail without the account.
3. Check it as in the proxy steps. The path with cookies must work:

   ```sh
   sudo tsmusic yt-check "daft punk get lucky"
   ```

4. Apply it with `sudo systemctl reload tsmusic` or `!config reload`, no restart needed.

When the file is missing, readable by other users or owned by another user, the bot does not start and a reload keeps the old settings. The error names the file and the fix.

### How the bot uses the file

- The cookies go only to yt-dlp runs with its default clients. With `player_clients` set, those are the retry of a lookup, and for a song the try after an age check or a bot check and the last try (of three, or of four for a song started from its lookup). With `player_clients = []`, every run.
- yt-dlp writes its cookie file back on exit, which two runs at once could break. So each run gets its own copy in a private temporary directory, removed afterwards, and the bot only reads your file.
- The bot reads the file for every run: to replace expired cookies, install a new export over it, without a restart or reload.

### When the cookies stop working

The chat says `YouTube asks to sign in to confirm this is not a bot` again, or yt-dlp says the cookies are no longer valid. Export new ones from a new private window and replace the file.
