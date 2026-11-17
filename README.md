# Qobuz for Chilpa

A third-party [Chilpa](https://github.com/vicrodh/chilpa) plugin that brings
Qobuz search, discovery, your favorites, your playlists and playback into
Chilpa. It is a single native executable that Chilpa runs as a sandboxed
process plugin (Bubblewrap on Linux, Seatbelt on macOS).

This plugin is not affiliated with or endorsed by Qobuz. It speaks the same
private API as the Qobuz web player, the way the QBZ player does, and the
Qobuz handling is adapted from QBZ's `qbz-qobuz` crate (see `NOTICE`). Using
it is the responsibility of whoever installs it. It does not download, rip or
store music: tracks are streamed for playback only.

## What it does

- **Search** across albums, tracks, artists and playlists, including global
  search and "Open music link" for `open.qobuz.com`, `play.qobuz.com` and
  `www.qobuz.com` links.
- **Discover**: New releases, Press awards, Qobuzissimes, Most streamed and
  Ideal discography.
- **Collection**: favorite albums, tracks and artists, and your playlists.
  Track hearts add and remove Qobuz favorites.
- **Album, artist and playlist** views.
- **Playback** of the original FLAC (or MP3 320 when that is all you choose),
  with Qobuz's ReplayGain values handed to Chilpa's normalization stage.

Not included yet: playlist editing, lyrics, labels and awards pages, native
Chilpa pages, and playback reporting to Qobuz.

## Install

Download the ZIP for your platform from the releases page and use
Settings > Plugins > Install from ZIP. Review the permissions and enable it.

Permissions it asks for:

| Permission | Why |
| --- | --- |
| `network`: `www.qobuz.com`, `play.qobuz.com`, `static.qobuz.com`, `streaming-qobuz-std.akamaized.net` | The API, the web player's application id, artwork, and the audio CDN. |
| `own_account` | The plugin runs its own sign-in and keeps the session token itself. |
| `register_source`, `register_panel` | A source with a sidebar entry. |

## Signing in

Open the plugin's settings and select **Open Qobuz sign-in**. Sign in on
qobuz.com in your browser; your password stays there. Qobuz then sends the
browser to `http://localhost:<port>/<random>`, which the plugin listens on
only for the duration of the sign-in, and the page says you can return to
Chilpa. Select **Check sign-in**.

If the browser runs on another machine, that last page will not load. Copy its
whole address, paste it into the field and select **Finish sign-in**.

A Qobuz account without a streaming subscription can sign in, but Qobuz only
serves previews for it.

## Where the credential lives

The Qobuz session token (`user_auth_token`), your user id, display name and
plan name are stored in `account.json` in the plugin's private data directory
(`/data` inside the Linux sandbox), readable only by your user. Nothing is
kept in the system keyring. **Sign out** in the settings, or uninstalling the
plugin, deletes it. The token is only sent to `www.qobuz.com`, and is never
written to logs or error messages.

The plugin's cache directory holds `bundle.json`: the application id and
signing secrets of the Qobuz web player, read from its public JavaScript
bundle and refreshed when Qobuz rotates them. These are not account data.

`preferences.json` in the data directory holds the chosen streaming quality.

## Quality

Choose in the settings: Hi-Res up to 24-bit / 192 kHz, Hi-Res up to 24-bit /
96 kHz, CD 16-bit / 44.1 kHz, or MP3 320 kbps. Chilpa's output limits lower
the request further (for example a 48 kHz device gets CD quality, so playback
stays bit-perfect), and a track Qobuz does not have in that format falls back
to the next one down.

## Telemetry

None. The plugin talks only to Qobuz, and only to do what you ask.

## Build

Requires Rust 1.85 or newer.

```sh
cargo test
python3 tools/build-native
python3 tools/smoke-native dist/chilpa-pg-qobuz-0.1.0-linux-x86_64
```

`build-native` prints the ZIP's path and SHA-256. Build each platform on that
platform; a Linux ZIP does not run on macOS. The smoke test runs the packaged
executable inside Bubblewrap the way Chilpa does, offline and without an
account.

## License

MIT. See `LICENSE` and `NOTICE`.
