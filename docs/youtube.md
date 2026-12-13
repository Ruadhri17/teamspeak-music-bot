# YouTube on a server

For the administrator of the server the bot runs on.

YouTube often blocks the addresses of data centers, so a bot on a VPS may fail where the same bot works at home. The log then shows `yt-dlp lookup failed` with `Sign in to confirm you're not a bot`, and `tsmusic yt-check` fails on every path. Two things help:

- [A proxy](#a-proxy) gives yt-dlp another address, for example through a VPN. The bot then plays without an account and with its fast default client.
- [Cookies](#cookies) of a YouTube account. They are also the only way to play age-restricted videos.

Both apply to YouTube only: the bot does not send SoundCloud through this proxy and gives it no cookies. A proxy set for the whole system (`https_proxy` in the environment of the service) still applies to yt-dlp, for SoundCloud too.

With more bots, all of them share the address, the proxy and the cookies, so YouTube sees them as one: many bots playing YouTube at once make it block a server sooner.

## A proxy

The bot sends only yt-dlp through the proxy, both the lookups and the audio. TeamSpeak keeps its direct connection.

1. Run a proxy that leads out through the VPN, listening only on `127.0.0.1`. For example WireGuard exposed as a local SOCKS5 proxy with wireproxy, or the HTTP proxy of the gluetun container.
2. Add the proxy to `/etc/tsmusic/secrets.toml`, or with `sudo tsmusic secrets edit` when the secrets are encrypted (the service does not read a plain file next to them):

   ```toml
   [youtube]
   proxy = "socks5h://127.0.0.1:1080"
   ```

   The schemes are `socks5h`, `socks5`, `socks4a`, `socks4`, `http` and `https`. Prefer `socks5h`: the proxy then also looks up the names, so DNS goes through the VPN too. A user name and password go into the URL, `socks5h://user:password@host:1080`, with special characters percent-encoded (`@` as `%40`). Live streams play only through an `http://` proxy, see below.
3. Check it. Under `network`, `yt-check` shows the proxy without the password, and the paths should work:

   ```sh
   sudo tsmusic yt-check "daft punk get lucky"
   ```

   Started as root, the check does not stay root: it runs again through systemd as the bot's user, with the secrets the service gets (encrypted ones too) and the service's view of `/home` and `/tmp`. Without systemd, run it as the bot's user: `sudo -u tsmusic tsmusic yt-check "daft punk get lucky"`.

4. Restart the bot, as it reads the secrets only at start: `sudo systemctl restart tsmusic`

How the bot uses the proxy:

- The URL lives in `secrets.toml` because it may carry a password. The bot refuses to start with a URL it cannot use, and the error names the line, not the value.
- yt-dlp gets it in its environment (`all_proxy`, `https_proxy`, `http_proxy`), not in its arguments, which every user of the server can see with `ps`. The log shows only the scheme, host and port, and the bot cuts the password out of yt-dlp's error output.
- yt-dlp downloads the audio itself, through the proxy as well. This matters because YouTube ties the address of a stream to the address that asked for it.
- Live streams are the exception: yt-dlp hands them to ffmpeg, which uses a proxy only when its URL starts with `http://` and connects directly otherwise. So with a `socks5h`, `socks5`, `socks4a`, `socks4` or `https` proxy, the bot refuses live streams (`live streams cannot play through the proxy`) and leaves them out of playlists, instead of connecting past the proxy.
- When the proxy is down, every song fails and the log shows `yt-dlp lookup failed` with `Connection refused`.

## Cookies

Two cases need the cookies of a signed-in YouTube account:

- **YouTube blocks the server** and there is no proxy, see above.
- **Age-restricted videos.** They need an account with a confirmed age. Without one the bot answers `this video is age-restricted`.

> **Use a separate Google account.** YouTube may block an account used by a bot, for a while or for good. The cookie file also gives full access to the account, so keep it as private as `secrets.toml`.

### Exporting the cookies

Follow [Exporting YouTube cookies](https://github.com/yt-dlp/yt-dlp/wiki/Extractors#exporting-youtube-cookies) in the yt-dlp wiki. In short: sign in to YouTube in a private browser window, export the `youtube.com` cookies with an extension listed in [How do I pass cookies to yt-dlp?](https://github.com/yt-dlp/yt-dlp/wiki/FAQ#how-do-i-pass-cookies-to-yt-dlp), then close the window and never open that session again. YouTube changes the cookies of a session that stays open in a browser, and the exported ones then stop working.

The file must be in the Netscape format: its first line is `# Netscape HTTP Cookie File` or `# HTTP Cookie File`.

### Setting up the bot

1. Copy the file next to the config and make it private to the bot:

   ```sh
   sudo install -o tsmusic -g tsmusic -m 600 cookies.txt /etc/tsmusic/youtube-cookies.txt
   ```

   Then delete the exported file from your computer and from any place you copied it through.
2. In `/etc/tsmusic/config.toml`:

   ```toml
   [sources.youtube]
   player_clients = []
   cookies_file = "youtube-cookies.txt"
   ```

   A relative path is relative to the config file. `player_clients = []` matters on a server that YouTube blocks: the preferred clients do not take cookies, so without this line every song would first fail without the account.
3. Check it as in the proxy steps above. The path with cookies must work:

   ```sh
   sudo tsmusic yt-check "daft punk get lucky"
   ```

4. Apply the change with `sudo systemctl reload tsmusic`, or `!config reload` from the chat. Both settings apply without a restart.

The bot does not start, and a reload keeps the old settings, when the file is missing, is readable by other users or belongs to another user. The error names the file and the fix.

### How the bot uses the file

- The cookies go only to the runs of yt-dlp that use its default clients. With `player_clients` set, that is the retry after the preferred clients failed; with `player_clients = []`, every run.
- yt-dlp writes its cookie file back when it exits, which two runs at once could break. So the bot never passes your file: each run gets its own copy in a private temporary directory, removed when the run ends. The bot only reads your file.
- The bot reads the file again for every run. To replace expired cookies, install a new export over the old file. No restart or reload is needed.

### When the cookies stop working

The log shows `Sign in to confirm you're not a bot` again, or yt-dlp says the account cookies are no longer valid. Export new cookies as described above, from a new private window, and replace the file.
