# Roadmap

Each milestone is a minor release. While below 1.0.0, a minor bump may break
config or behaviour; patch releases are bug fixes only.

## v0.1.0 — Connect & authenticate
- [x] Config file at `$XDG_CONFIG_HOME/jellyfin-tui/config.toml` (server URL, username)
- [x] Stable `DeviceId` (UUID generated once, stored in config)
- [x] `GET /System/Info/Public` to validate the server URL and read its version
- [x] Login with username/password: `POST /Users/AuthenticateByName`
- [x] Login with Quick Connect: `/QuickConnect/Initiate` → poll `/QuickConnect/Connect` → `/Users/AuthenticateWithQuickConnect`
- [x] Store the access token in `$XDG_DATA_HOME/jellyfin-tui/session.toml` (mode 0600)
- [x] OS keyring storage: Secret Service (Linux) / Keychain (macOS), the 0600 file as fallback
- [x] Logout: `POST /Sessions/Logout`
- [x] List libraries: `GET /UserViews`

## v0.2.0 — Browse
- [x] TUI shell: header, list pane, details pane, status bar, help overlay (`?`)
- [x] Navigate library → (series → season →) items; `Enter` opens, `Backspace` goes up
- [x] Paginated item lists: `GET /Items?ParentId=…&StartIndex=…&Limit=…`
- [x] Sorting and filters (name, date added, rating…; unplayed, favorites, genre), remembered per library
- [x] Browse by genre (`e`), genres in details link to the genre (`E`)
- [x] Details pane: overview, year, runtime, rating, played state
- [x] Vim-style and arrow keys
- [x] Configurable keybindings (`[keys]` in config.toml, see docs/KEYBINDINGS.md)
- [x] Mouse: click to select/open, click buttons, scroll wheel in lists, double-click to play
- [x] Keyboard parity: every clickable element is also reachable by keyboard (see ARCHITECTURE "Input")
- [x] Visible focus indicator; `Tab`/`Shift+Tab` cycle focus between panes and buttons
- [x] Action bar on the details pane: [Play] [Mark played] [Favorite] — clickable, with key hints
- [x] Separate [Resume] / [Play from start] choice

## v0.3.0 — Playback
- [x] `POST /Items/{id}/PlaybackInfo` to pick a media source (direct play first)
- [x] Launch `mpv` with `--input-ipc-server`; the stream URL is sent over IPC, never on the command line
- [x] Read position over mpv JSON IPC; report to server:
      `/Sessions/Playing`, `/Sessions/Playing/Progress` (every ~10 s), `/Sessions/Playing/Stopped`
- [x] Resume from `UserData.PlaybackPositionTicks` (`--start=`)
- [x] Transcoding fallback via `TranscodingUrl`
- [x] Max-bitrate setting in config
- [x] Pause/seek/stop/next/previous controls from the TUI (player bar + keys)

## v0.4.0 — Home screen & library actions
- [x] Continue Watching: `GET /UserItems/Resume`
- [x] Next Up: `GET /Shows/NextUp`
- [x] Recently Added: `GET /Items/Latest`
- [x] Search: `GET /Items?searchTerm=…&Recursive=true`
- [x] Mark played/unplayed: `POST`/`DELETE /UserPlayedItems/{id}`
- [x] Favorites: `POST`/`DELETE /UserFavoriteItems/{id}`
- [x] Autoplay next episode (across seasons)

## v0.5.0 — Tracks & music
- [x] Choose audio and subtitle streams (from `MediaStreams`), pass to mpv
- [x] External subtitles: `/Videos/{id}/{mediaSourceId}/Subtitles/{index}/Stream.{format}`
- [x] Music: artists → albums → tracks, play queue, in-terminal playback (no window)
- [x] Shuffle / repeat
- [x] Media keys and status bars via MPRIS (Linux)
- [x] Gapless music (one mpv playlist instead of one mpv per track)
- [ ] Audio streaming via `/Audio/{id}/universal`

## v0.6.0 — Polish
- [x] Poster/thumbnail images (`/Items/{id}/Images/Primary`) via kitty / sixel / half-blocks
- [x] Photo viewer
- [ ] Response cache for faster startup; offline indication
- [ ] Multiple servers / users
- [ ] Remote control & server messages over WebSocket `/socket`
- [ ] Themes

## v1.0.0 — Stable
- [ ] Config format frozen and documented
- [ ] Integration tests against a containerised Jellyfin
- [x] Nix flake package (Linux, aarch64 macOS)
- [ ] Other packages / release binaries (AUR, Homebrew…)
- [x] License: MIT
- [ ] Man page and `--help` complete
