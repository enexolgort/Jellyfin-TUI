# jellyfin-tui

A terminal client for [Jellyfin](https://jellyfin.org): browse your libraries from the
keyboard or mouse and play media through `mpv`, with watch progress synced back to the server.

> Status: v0.3.0 — browse, play video and music, queue and autoplay, posters and photos. See [docs/ROADMAP.md](docs/ROADMAP.md) and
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
images = true     # posters, covers and photos in the terminal
```

Before committing: `cargo fmt && cargo clippy --all-targets -- -D warnings && cargo test`.

## Contributing

- Versioning follows [Semantic Versioning](https://semver.org); releases are git tags `vX.Y.Z`.
- Commits follow [Conventional Commits](https://www.conventionalcommits.org)
  (`feat:`, `fix:`, `docs:`, `refactor:`, `test:`, `chore:`).
- Every user-visible change gets a line in [CHANGELOG.md](CHANGELOG.md) under `Unreleased`.
- Work happens on short-lived branches (`feat/login`, `fix/resume-offset`) merged into `main`.
