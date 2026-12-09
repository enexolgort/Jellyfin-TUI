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
- [ ] OS keyring storage (moved to v0.6.0)
- [x] Logout: `POST /Sessions/Logout`
- [x] List libraries: `GET /UserViews`

## v0.2.0 — Browse
- [ ] TUI shell: header, list pane, details pane, status bar, help overlay (`?`)
- [ ] Navigate library → (series → season →) items; `Enter` opens, `Backspace` goes up
- [ ] Paginated item lists: `GET /Items?ParentId=…&StartIndex=…&Limit=…`
- [ ] Sorting and filters (name, date added, played/unplayed)
- [ ] Details pane: overview, year, runtime, rating, played state
- [ ] Vim-style and arrow keys; configurable keybindings
- [ ] Mouse: click to select/open, click buttons, scroll wheel in lists, double-click to play
- [ ] Keyboard parity: every clickable element is also reachable by keyboard (see ARCHITECTURE "Input")
- [ ] Visible focus indicator; `Tab`/`Shift+Tab` cycle focus between panes and buttons
- [ ] Action bar on the details pane: [Play] [Resume] [Mark played] [Favorite] — clickable, with key hints

## v0.3.0 — Playback
- [ ] `POST /Items/{id}/PlaybackInfo` to pick a media source (direct play first)
- [ ] Launch `mpv` with the stream URL and `--input-ipc-server`
- [ ] Read position over mpv JSON IPC; report to server:
      `/Sessions/Playing`, `/Sessions/Playing/Progress` (every ~10 s), `/Sessions/Playing/Stopped`
- [ ] Resume from `UserData.PlaybackPositionTicks` (`--start=`)
- [ ] Transcoding fallback via `TranscodingUrl`, with a max-bitrate setting

## v0.4.0 — Home screen & library actions
- [ ] Continue Watching: `GET /UserItems/Resume`
- [ ] Next Up: `GET /Shows/NextUp`
- [ ] Recently Added: `GET /Items/Latest`
- [ ] Search: `GET /Items?searchTerm=…&Recursive=true`
- [ ] Mark played/unplayed: `POST`/`DELETE /UserPlayedItems/{id}`
- [ ] Favorites: `POST`/`DELETE /UserFavoriteItems/{id}`
- [ ] Autoplay next episode

## v0.5.0 — Tracks & music
- [ ] Choose audio and subtitle streams (from `MediaStreams`), pass to mpv
- [ ] External subtitles: `/Videos/{id}/{mediaSourceId}/Subtitles/{index}/Stream.{format}`
- [ ] Music: artists → albums → tracks, play queue, shuffle/repeat
- [ ] Audio streaming via `/Audio/{id}/universal`

## v0.6.0 — Polish
- [ ] Poster/thumbnail images (`/Items/{id}/Images/Primary`) via kitty / sixel / half-blocks
- [ ] Response cache for faster startup; offline indication
- [ ] Multiple servers / users
- [ ] Remote control & server messages over WebSocket `/socket`
- [ ] Themes

## v1.0.0 — Stable
- [ ] Config format frozen and documented
- [ ] Integration tests against a containerised Jellyfin
- [ ] Packaged releases (Linux/macOS binaries, AUR/Homebrew/Nix as feasible)
- [ ] Man page and `--help` complete
