# Changelog

All notable changes to this project are documented here.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and the project uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- Browse by genre: `e` (or the [♫ Genres] button on a library's list) lists
  the genres of the library, and opening one lists its albums, or its films
  and series. On the home screen, `e` uses the selected library.
- Genres in the details pane (songs, albums, films…): each name opens the
  genre. `E` does the same from the keyboard, with a menu when there are
  several. Both keys can be changed (`genres`, `go_to_genre`).
- Total durations: an album, a season or a list of songs shows its track count
  and total length in the list title (`Blue Album · 12 tracks · 52m`) once
  fully loaded; the player bar shows how long the queue has left
  (`· 48m left`, not while repeating); albums and playlists show `52m total`
  in their details.

## [0.8.0] - 2026-12-10

### Added
- Artist and album links: in the details pane and the player bar the artist
  name opens the artist and a track's title (or the album name) opens the album
  with the track selected. Keys: `a` (artist), `A` (album).
- `max_bitrate` in the config (e.g. `max_bitrate = "8M"`, also `"1500k"`,
  `"20 Mbps"` or bits/s): streams above it are transcoded by the server, for
  slow connections. The player bar shows `transcoding` when the server
  converts the stream.
- The access token is stored in the OS keyring: the Secret Service on Linux
  (GNOME Keyring, KWallet, …) or the Keychain on macOS. Without one (SSH,
  headless) it falls back to `session.toml` as before, and `login` says where
  the token went and why. `status` shows where it is stored.
- `JELLYFIN_TUI_NO_KEYRING=1` keeps the token in the file.
- Configurable keybindings: a `[keys]` table in `config.toml` maps action names
  (`play`, `next`, `quit`, …) to one key or a list of keys, e.g. `quit = "ctrl+q"`.
  Buttons, the player bar, the list header, the status bar and the help show the
  configured keys. Conflicting keys, unknown actions and unreadable keys are
  reported at startup. Ctrl+C always quits. See `docs/KEYBINDINGS.md`.

### Changed
- The project is licensed under the MIT license (`LICENSE`).
- Continuous integration on GitHub Actions: formatting, clippy and tests on
  Linux and macOS, the player tests against a real mpv, and the Nix build.

### Security
- The token is no longer written to disk when a keyring is available. Sessions
  saved by older versions are moved into the keyring on the next start, and
  the token is removed from `session.toml`. `logout` deletes the keyring entry
  and the file.

## [0.7.0] - 2026-12-10

### Added
- Sorting and filters for libraries and folders: [⇅ Sort (o)] and [⚲ Filter (F)]
  on the list header. Sort by name, date added, release date, rating, runtime
  or last played; show only unplayed / played items, favorites, or one genre.
  The choice is remembered per library (`views.toml` in the data directory).

## [0.6.0] - 2026-12-10

### Added
- Desktop integration (Linux, MPRIS): status bars such as Quickshell or Waybar show
  the title, artist, cover and progress; media keys, the bar and `playerctl`
  control playback (play/pause, next, previous, seek, shuffle, repeat), also
  when the terminal is not focused. `mpris = false` in the config turns it off.
- Gapless music: one mpv plays the whole album or queue, the next track is
  loaded ahead of time and starts without a gap. Next (`n`, media key) skips
  inside the same player, so it is instant too.

## [0.5.0] - 2026-12-10

### Added
- Resume or start over: Play says [▶ Resume (p)] when there is a saved position,
  and [⟲ From start (P)] (or `P`) plays from the beginning.
- Shuffle (`S`) and repeat (`R`: off → all → one) in the player bar.
- Nix flake: `nix run` / `nix build`, a package with mpv bundled on its PATH,
  an overlay and a dev shell (`nix develop`).

## [0.4.0] - 2026-12-09

### Added
- Home screen: Continue Watching, Next Up, Recently Added and Favorites above
  your libraries.
- Search: `/` or the [/ Search] button in the header; Enter searches, Esc cancels.
- Choose audio and subtitles: [⚙ Tracks (t)] opens a picker listing the audio
  tracks and subtitles (embedded and external) of a movie or episode; Play there
  starts with your choice. Plain Play keeps using the defaults.
- Album covers for tracks and series posters for episodes in the details pane;
  tracks show "Artist · Album (track n)".

### Fixed
- Action buttons wrap to a second line on narrow terminals instead of being cut off.
- Autoplay from Continue Watching, search or favorites no longer jumps to an
  episode of another show or a track of another album.

## [0.3.0] - 2026-12-09

### Added
- Posters, album covers and photos shown in the terminal: kitty, sixel or
  iTerm2 graphics when the terminal supports them, colored half-blocks otherwise.
- Full-screen photo viewer: Enter/Play on a photo; ←/→ (or n/b, mouse wheel,
  buttons) for previous/next, Esc closes.
- `images = false` config option to turn images off.

### Fixed
- Opening a photo no longer fails trying to play it in mpv.

## [0.2.0] - 2026-12-09

### Added
- Interactive interface: run `jellyfin-tui` with no arguments. Browse libraries,
  series, seasons and episodes with the keyboard (arrows / j k, Enter, Esc, Tab,
  `?` help) or the mouse (click, double-click, buttons, scroll wheel).
- Playback in mpv: Enter, `p`, the Play button or a double-click plays the item,
  resuming where you left off. Progress is reported to the server, so resume and
  watched state stay in sync with other Jellyfin apps. Shown in the status bar.
- Mark played (`w`) and Favorite (`f`) buttons.
- `jellyfin-tui play <item-id>` command.
- Music plays straight from the terminal (no mpv window), controlled from the TUI.
- Player bar while something plays: title, time, clickable progress bar and buttons
  ◁ Prev (`b`), « 10s (`[`), Pause (`x`), 10s » (`]`), ■ Stop (`s`), ▷ Next (`n`).
- Play queue and autoplay: the rest of an album plays after a track; the next
  episode plays after an episode, across seasons. Play on an album, season or
  playlist plays all of it. `autoplay = false` in the config turns it off.
- Music artists open to their albums; album tracks are listed in track order.
- API support for Continue Watching, Next Up, Recently Added and search (screens to follow).
- `mouse = false` config option to turn mouse support off.

### Security
- The stream URL (which contains the access token) is passed to mpv over its
  private IPC socket, never on the command line where other users could read it.

## [0.1.0] - 2026-12-09

### Added
- `jellyfin-tui login`: log in with username/password or Quick Connect (`-q`).
- `jellyfin-tui logout`, `status` and `libraries` commands.
- Config file (`~/.config/jellyfin-tui/config.toml`) with a stable device id.
- Session token saved to `~/.local/share/jellyfin-tui/session.toml`, readable only by you.
- Project plan: README, roadmap, architecture notes, changelog.
- Input requirements: full keyboard control plus mouse support (clickable buttons, scrolling).
