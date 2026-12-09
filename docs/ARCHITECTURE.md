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

## Security

- Never log tokens or full stream URLs (they embed `api_key`).
- Token file permissions 0600; prefer the OS keyring.
- Allow HTTPS with custom CA; warn loudly on plain HTTP to non-local hosts.

## Testing

- Unit: api models deserialising captured JSON fixtures; app state transitions.
- Integration: `docker run jellyfin/jellyfin` with a tiny sample library, run in CI.
- Manual: a checklist per release (login, browse, play, resume, mark played).
