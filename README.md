# jellyfin-tui

[![CI](https://github.com/enexolgort/Jellyfin-TUI/actions/workflows/ci.yml/badge.svg)](https://github.com/enexolgort/Jellyfin-TUI/actions/workflows/ci.yml)

A terminal client for [Jellyfin](https://jellyfin.org): browse your libraries from the
keyboard or mouse and play media through `mpv`, with watch progress synced back to the server.

> Status: v0.8.0 — home screen, search, video and music playback with queue and autoplay, track selection, posters and photos, resume or start over, shuffle and repeat, Nix package, gapless music, media keys and status bars (MPRIS), sorting and filters, artist and album links, configurable keys, OS keyring, bitrate limit.
> [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Requirements (planned)

- A Jellyfin server (10.9 or newer)
- `mpv` on `PATH` for playback
- A terminal with true-color and mouse support (most modern terminals); kitty/sixel support optional (posters)

## Build and run

Needs `cargo`, `rustc` and a C linker (`gcc`).

```
cargo build --release
./target/release/jellyfin-tui login            # or: login -q  for Quick Connect
./target/release/jellyfin-tui libraries
```

Config lives in `~/.config/jellyfin-tui/config.toml`:

```toml
mouse = true      # mouse support in the interface
autoplay = true   # play the next track / episode when one ends
max_bitrate = "8M"   # optional: lower it on slow connections (server transcodes)
images = true     # posters, covers and photos in the terminal
mpris = true      # show what plays in status bars, control it with media keys (Linux)
```

`max_bitrate` caps the stream (e.g. `"8M"`, `"1500k"`, `"20 Mbps"`; default
120 Mbit/s): anything above it is transcoded by the server, and the player bar
then shows `transcoding`.

### Where the access token is stored

`login` puts the access token in the OS keyring: the Secret Service on Linux
(GNOME Keyring, KWallet, KeePassXC, …) or the login Keychain on macOS, under the
service `jellyfin-tui`. The rest of the session (server, user) stays in
`~/.local/share/jellyfin-tui/session.toml`, with `token_store = "keyring"`.

When there is no keyring (SSH, headless, no Secret Service running) or it can't
be unlocked, the token goes into `session.toml` instead (`token_store = "file"`,
readable only by you), and `login` says so and why. `jellyfin-tui status` shows
which one is used; `logout` removes the token from both.

Set `JELLYFIN_TUI_NO_KEYRING=1` to always use the file (scripts, tests). To move
a keyring login back to the file: `jellyfin-tui logout`, then
`JELLYFIN_TUI_NO_KEYRING=1 jellyfin-tui login`; it stays in the file afterwards,
with or without the variable. Sessions saved by older versions (token in the
file) are moved into the keyring the next time one is available.

### Keybindings

`?` shows every key. To change them, add a `[keys]` table to the config file,
mapping action names to one key or a list of keys:

```toml
[keys]
play = "ctrl+p"            # replaces the default(s) for that action
next = ["N", "ctrl+Right"]
quit = "ctrl+q"
```

Unlisted actions keep their defaults, and buttons show the first key you give.
A key bound to two actions, an unknown action or an unreadable key is reported
at startup and the program exits. Ctrl+C always quits. All action names, their
defaults and the key syntax: [docs/KEYBINDINGS.md](docs/KEYBINDINGS.md).

### Sorting and filters

In a library or folder, `o` (or the [⇅ …] button on the list) chooses the sort
order and `F` (or [⚲ Filter]) shows only unplayed / played items, favorites, or
a genre. The server does the sorting, so it stays fast on large libraries, and
the choice is remembered per library in `~/.local/share/jellyfin-tui/views.toml`.

### Genres

`e` (or [♫ Genres] on the list) lists the genres of the library you are in, or
of the library selected on the home screen. Opening a genre shows its albums
(music) or its films and series. The details pane shows an item's genres; click
one, or press `E`, to open it (with several, `E` asks which).

### Media keys and status bars (Linux)

jellyfin-tui registers as an MPRIS player (`org.mpris.MediaPlayer2.jellyfin_tui`),
like other music players. Status bars (Quickshell, Waybar, …) show the title,
artist, cover and progress, and play/pause, next, previous and seek work from
them, from `playerctl`, and from your keyboard's media keys, even when the
terminal is not focused. Media keys reach it if your desktop sends them to
MPRIS players; most do, and on a bare compositor the usual bindings are
`playerctl play-pause`, `playerctl next` and `playerctl previous`.

Before committing: `cargo fmt && cargo clippy --all-targets -- -D warnings && cargo test`.

## Install with Nix

The repo is a flake (`mpv` is bundled onto the program's `PATH`). Try it without installing:

```
nix run git+file:///path/to/jellyfin-tui -- login
nix build git+file:///path/to/jellyfin-tui   # binary in ./result/bin/jellyfin-tui
```

To install it from your own NixOS or home-manager flake, add the input and the package
yourself:

```nix
# flake.nix
inputs.jellyfin-tui.url = "git+file:///path/to/jellyfin-tui";

# NixOS module
environment.systemPackages = [ inputs.jellyfin-tui.packages.${pkgs.stdenv.hostPlatform.system}.default ];
# or home-manager
home.packages = [ inputs.jellyfin-tui.packages.${pkgs.stdenv.hostPlatform.system}.default ];
```

`nix develop` opens a shell with cargo, rustc, rustfmt, clippy, rust-analyzer and mpv.

## Contributing

- Versioning follows [Semantic Versioning](https://semver.org); releases are git tags `vX.Y.Z`.
- Commits follow [Conventional Commits](https://www.conventionalcommits.org)
  (`feat:`, `fix:`, `docs:`, `refactor:`, `test:`, `chore:`).
- Every user-visible change gets a line in [CHANGELOG.md](CHANGELOG.md) under `Unreleased`.
- Work happens on short-lived branches (`feat/login`, `fix/resume-offset`) merged into `main`.

## License

MIT, see [LICENSE](LICENSE).
