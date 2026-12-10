# Architecture

## Layers

```
┌──────────────────────────────────────────────┐
│ ui        screens, widgets, keymap, rendering│
├──────────────────────────────────────────────┤
│ app       state machine, actions, event loop │
├───────────────┬──────────────┬───────────────┤
│ api client    │ player       │ config/storage│
│ (HTTP + WS)   │ (mpv IPC)    │ (XDG, keyring)│
└───────────────┴──────────────┴───────────────┘
```

- **api** — typed wrapper over the Jellyfin REST API. No UI knowledge. Easy to test
  against recorded responses.
- **player** — spawns `mpv`, talks JSON IPC over a Unix socket (`observe_property time-pos`,
  `pause`, `eof-reached`), emits events (position, paused, ended).
- **config/storage** — config file, token, device id, cache dir.
- **app** — single source of truth for state. Receives events (key press, API response,
  player event, timer tick) and produces new state + side effects. Network and player I/O
  run asynchronously so the UI never blocks.
- **ui** — pure rendering of app state; no I/O.

## Input: keyboard and mouse

The app must be fully usable with the keyboard alone **and** clickable with the mouse.

- **One action layer.** Keys and clicks are both translated into the same `Action`
  (`Open`, `Back`, `Play`, `TogglePlayed`, `FocusNext`, …). The app only handles actions,
  so a button and its shortcut can never diverge.
- **Keyboard parity rule.** Nothing may exist that only the mouse can reach. Every button
  shows its shortcut in its label, e.g. `[▶ Play (p)]`.
- **Configurable keys.** `tui::keymap::KeyMap` (defaults + the config's `[keys]`) maps
  keys to actions; `input::key_to_action` takes it as an argument, and labels show each
  action's primary key from it. Every action keeps at least one key, so the parity rule
  holds with custom keys too. See [KEYBINDINGS.md](KEYBINDINGS.md).
- **Focus.** Exactly one focused element, always visibly highlighted. `Tab` / `Shift+Tab`
  move focus between panes and buttons; arrows / `j` `k` move inside lists; `Enter`
  activates; `Esc` / `Backspace` goes back; `?` shows all bindings.
- **Mouse.** Enable terminal mouse reporting. Left click focuses and selects; clicking a
  button or double-clicking a list row activates it; scroll wheel scrolls the pane under the
  pointer; hover highlight is optional.
- **Hit-testing.** Each render records the screen rectangle of every clickable element;
  a click is mapped to the element whose rectangle contains it (frameworks like Textual do
  this for you; with ratatui / Bubble Tea it is a small layer we write).
- **Terminal caveats.** Mouse reporting stops the terminal's own text selection — most
  terminals allow selection with `Shift`+drag. Provide `mouse = false` in config for
  people who prefer it off. Mouse capture is released while `mpv` runs in the same terminal.

## Jellyfin essentials

**Auth header** — sent on every request:

```
Authorization: MediaBrowser Client="jellyfin-tui", Device="<hostname>",
               DeviceId="<uuid>", Version="<app version>", Token="<access token>"
```

Omit `Token` before login. `AuthenticateByName` returns `AccessToken` and `User.Id`.

**Ticks** — positions and runtimes are in ticks: 1 s = 10,000,000 ticks.

**Useful `Fields`** for item queries: `Overview,PrimaryImageAspectRatio,MediaSources,
MediaStreams,UserData,ChildCount`. Also send `EnableImageTypes`/`ImageTypeLimit` to keep
responses small.

**Server versions** — target 10.9+ (uses `/UserViews`, `/UserItems/...`,
`/UserPlayedItems/...`). Older servers used `/Users/{userId}/...` paths; check
`/System/Info/Public` → `Version` and warn if unsupported.

**API reference** — every server serves its OpenAPI spec at `/api-docs/openapi.json`
(Swagger UI at `/api-docs/swagger`). Generating types from it is an option.

**Discovery (optional)** — UDP broadcast `Who is JellyfinServer?` to port 7359; servers
reply with JSON containing `Address` and `Name`.

## Playback flow

1. `POST /Items/{id}/PlaybackInfo` with a device profile → `MediaSources`, `PlaySessionId`.
2. Direct play: `/Videos/{id}/stream?static=true&mediaSourceId=…&api_key=<token>`;
   otherwise use the source's `TranscodingUrl`.
3. `mpv --start=<seconds> --input-ipc-server=<sock> --force-media-title=<name> <url>`.
4. Report `Playing` → `Progress` every ~10 s and on pause/seek → `Stopped` on exit,
   always with `ItemId`, `MediaSourceId`, `PlaySessionId`, `PositionTicks`.

### Sorting and filters

- `Source::Children { parent_id, view: ListView }`: the view travels with the
  source, so paging, refresh and "play the whole folder" all use it.
  `ListView::apply` turns it into `sortBy`, `sortOrder`, `filters`, `genres`.
- `tui::menu::Menu` is a generic modal list (keys + mouse) returning the chosen
  row; `App::menu_outcome` gives the rows meaning (sort, filter, genre).
- Non-default views are saved in `views.toml` (data dir) via `Effect::SaveViews`
  and applied by `App::with_saved_view` when a folder opens.

### Genres

- `Source::Genres { parent_id }` pages through `GET /Genres?parentId=` (items of
  type `Genre` or `MusicGenre`); opening one gives `Source::Genre(GenreQuery)`,
  `GET /Items?genreIds=…&recursive=true&includeItemTypes=MusicAlbum,Movie,Series`
  (a genre id only matches its own kind, so one type list serves music and video),
  limited to the library when browsed from it.
- `ITEM_FIELDS` asks for `Genres`, which fills `Genres` and `GenreItems` (with
  ids). The details pane links each one (`Target::GenreLink(from, index)`);
  `Action::GoToGenre(from, None)` opens the only genre or a `MenuKind::GoToGenre` menu.

### Gapless music

- After every update `App::preload_effects()` compares `upcoming()` (what
  `advance()` would play next, music only) with what mpv has queued and sends
  `PlayerControl::Preload` to append it (`loadfile <url> append -1
  start=0,aid=auto,sid=auto`) or `playlist-clear` to drop it.
- On `start-file` for the preloaded entry the session reports `Stopped` for the
  old item and `Playing` for the new one, and sends `PlaybackEvent::Advanced`;
  the app moves its queue without starting a player.
- Failure anywhere (PlaybackInfo, old mpv without entry ids) leaves the old
  behaviour: the item ends, the app starts a new mpv for the next one.

## Desktop integration (MPRIS, Linux)

- `tui::media`: `App::media_state()` is a plain snapshot of what plays; commands
  from outside arrive as `AppEvent::Remote` and go through `App::remote`, which
  reuses the keyboard actions (Next/Previous follow the queue, shuffle, repeat).
- `tui::mpris`: a tokio task owns the D-Bus server (`mpris-server` / `zbus`). It
  diffs snapshots into `PropertiesChanged`, emits `Seeked` when the position
  jumps, and answers `Position` by extrapolating from the last report.
- The cover is fetched once per track, re-encoded as PNG into `$XDG_RUNTIME_DIR`
  and shared as `file://` (a server URL would need the token, and the bus is
  readable by every app). The file is deleted on track change and on exit.
- No session bus (SSH, headless): the task just ends; the TUI works as before.

## Security

- Never log tokens or full stream URLs (they embed `api_key`).
- The access token lives in the OS keyring (Secret Service over D-Bus on Linux,
  pure Rust via `secret-service` + zbus; Keychain on macOS), as service
  `jellyfin-tui`, account `<user_id>@<server_url>`. `session.toml` (0600) keeps
  the rest plus `token_store = "keyring" | "file"`.
- Fallback to the 0600 file when the keyring fails (no D-Bus or Secret Service,
  locked and the prompt dismissed, 60 s timeout) or `JELLYFIN_TUI_NO_KEYRING` is
  set; `login` prints where the token went and why. Old files with the token in
  them are moved into the keyring on load when it is available, else used as is.
- Keyring calls may block on an unlock prompt: they only run in the CLI flow
  (login, logout, status, and once before the TUI starts), never in the TUI loop.
  Errors and `Debug` output never contain the token.
- Allow HTTPS with custom CA; warn loudly on plain HTTP to non-local hosts.

## Testing

- Unit: api models deserialising captured JSON fixtures; app state transitions.
- Integration: `docker run jellyfin/jellyfin` with a tiny sample library, run in CI.
- D-Bus: `JELLYFIN_TUI_DBUS_TEST=1 dbus-run-session -- cargo test -- --ignored mpris`
  drives the MPRIS server with `playerctl` on a private bus (never the desktop's).
- Keyring: the session logic is tested against an in-memory `TokenStore`. The real
  Secret Service backend runs only on a private bus with a throwaway daemon, with
  `HOME`, `XDG_DATA_HOME` and `XDG_RUNTIME_DIR` in a temp dir:
  `JELLYFIN_TUI_KEYRING_TEST=1 dbus-run-session -- sh -c 'echo -n test | gnome-keyring-daemon --unlock --components=secrets --daemonize; cargo test -- --ignored keyring'`
- Manual: a checklist per release (login, browse, play, resume, mark played).
