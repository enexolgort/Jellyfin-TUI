//! The interactive terminal interface: browse, play, mark played, favorite.
//!
//! - `action` — the `Action` enum every input is translated into
//! - `input` — key → Action and mouse → Action (via [`hit`])
//! - `keymap` — configurable keys: defaults plus the config's `[keys]` table
//! - `hit` — reusable hit-testing and double-click detection
//! - `app` — state and transitions (`App::handle_action`), no I/O
//! - `ui` — rendering
//! - `media` / `mpris` — playback seen and controlled from the desktop (Linux)
//! - `terminal` — raw mode / alternate screen / mouse capture, restored on exit and panic
//!
//! Network calls run as tokio tasks and report back over a channel, so rendering
//! never waits for the server.

pub mod action;
pub mod app;
pub mod hit;
pub mod images;
pub mod input;
pub mod keymap;
pub mod media;
pub mod menu;
#[cfg(target_os = "linux")]
pub mod mpris;
pub mod terminal;
pub mod tracks;
pub mod ui;

use crate::api::Client;
use crate::api::models::{BaseItem, ItemsResult};
use crate::config::{Config, Session};
use crate::player::{self, PlayRequest, PlayerControl, PlayerOptions};
use anyhow::Result;
use app::{App, AppEvent, Effect, Section, Source, UserDataChange, home_page, is_audio};
use futures_util::StreamExt;
use hit::{ClickTracker, DOUBLE_CLICK};
use ratatui::crossterm::event::{Event, EventStream, KeyEventKind, MouseEventKind};
use ratatui_image::picker::Picker;
use ratatui_image::picker::cap_parser::QueryStdioOptions;
use std::path::Path;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// Run the TUI until the user quits.
pub async fn run(
    config: &Config,
    session: &Session,
    client: Client,
    views_file: &Path,
) -> Result<()> {
    // Check the keys first: a bad `[keys]` table stops before the terminal is touched.
    let keys = keymap::KeyMap::from_config(&config.keys).map_err(|e| {
        let file = crate::config::Paths::from_xdg().map_or("the config file".into(), |p| {
            p.config_file.display().to_string()
        });
        anyhow::anyhow!("invalid [keys] in {file} (see docs/KEYBINDINGS.md):\n{e}")
    })?;
    // Ask the terminal which image protocol it speaks before the TUI owns stdin;
    // without an answer (e.g. inside some multiplexers), fall back to half-blocks.
    let picker = config.images.then(|| {
        // Terminals answer within milliseconds; don't stall startup on one that never does.
        let options = QueryStdioOptions {
            timeout_ms: 500,
            ..Default::default()
        };
        Picker::from_query_stdio_with_options(options).unwrap_or_else(|_| Picker::halfblocks())
    });
    let mut app = App::new(session.server_url.clone(), session.user_name.clone());
    app.autoplay = config.autoplay;
    app.keys = keys;
    app.images = images::Images::new(picker);
    app.views = crate::config::load_views(views_file);
    let mut guard = terminal::TerminalGuard::new(config.mouse)?;
    let result = event_loop(
        &mut guard.terminal,
        &mut app,
        client,
        &session.user_id,
        config.mpris,
        views_file,
        config.max_streaming_bitrate(),
    )
    .await;
    drop(guard);
    result
}

async fn event_loop(
    terminal: &mut terminal::Term,
    app: &mut App,
    client: Client,
    user_id: &str,
    mpris: bool,
    views_file: &Path,
    max_bitrate: u64,
) -> Result<()> {
    let (tx, mut rx) = mpsc::unbounded_channel();
    #[cfg(target_os = "linux")]
    let mpris = mpris.then(|| mpris::Mpris::spawn(client.clone(), tx.clone()));
    #[cfg(not(target_os = "linux"))]
    let _ = mpris;
    let mut events = EventStream::new();
    let mut clicks = ClickTracker::new(DOUBLE_CLICK);
    let mut picker_clicks = ClickTracker::new(DOUBLE_CLICK);

    let mut playback: Option<ActivePlayback> = None;
    let mut effects = app.start();
    effects.extend(app.image_effects());
    run_effects(
        effects,
        &client,
        user_id,
        &tx,
        &mut playback,
        views_file,
        max_bitrate,
    );
    let mut redraw = true;
    loop {
        #[cfg(target_os = "linux")]
        if let Some(mpris) = &mpris {
            mpris.update(app.media_state());
        }
        if redraw {
            terminal.draw(|frame| ui::render(frame, app))?;
        }
        if app.should_quit {
            stop_playback(playback.take()).await;
            #[cfg(target_os = "linux")]
            if let Some(mpris) = mpris {
                mpris.close().await;
            }
            return Ok(());
        }
        redraw = true;
        let mut effects = tokio::select! {
            event = events.next() => match event {
                Some(Ok(Event::Key(key))) if key.kind == KeyEventKind::Press => {
                    if app.tracks.is_some() {
                        app.tracks_key(key)
                    } else if app.menu.is_some() {
                        app.menu_key(key)
                    } else if app.search.is_some() {
                        input::text_key(key).map(|k| app.handle_text(k)).unwrap_or_default()
                    } else {
                        let action = if app.viewer {
                            input::viewer_key_to_action(&app.keys, key)
                        } else {
                            input::key_to_action(&app.keys, key)
                        };
                        action.map(|a| app.handle_action(a)).unwrap_or_default()
                    }
                }
                Some(Ok(Event::Mouse(mouse))) if app.tracks.is_some() => {
                    // the picker is modal and keeps its own hit map
                    let double = matches!(mouse.kind, MouseEventKind::Down(_))
                        && app
                            .tracks
                            .as_ref()
                            .and_then(|d| d.picker.target_at(mouse.column, mouse.row))
                            .is_some_and(|t| picker_clicks.click(t, Instant::now()));
                    app.tracks_mouse(mouse, double)
                }
                Some(Ok(Event::Mouse(mouse))) if app.menu.is_some() => app.menu_mouse(mouse),
                Some(Ok(Event::Mouse(mouse))) => {
                    if matches!(mouse.kind, MouseEventKind::Moved | MouseEventKind::Drag(_)) {
                        redraw = false;
                    }
                    input::mouse_to_action(mouse, &app.hits, &mut clicks, Instant::now())
                        .map(|a| app.handle_action(a))
                        .unwrap_or_default()
                }
                Some(Ok(_)) => Vec::new(), // resize, focus, paste: just redraw
                Some(Err(e)) => return Err(e.into()),
                None => return Ok(()),
            },
            Some(event) = rx.recv() => app.handle_event(event),
        };
        effects.extend(app.image_effects());
        // after Play (which starts the player) so the preload reaches the new one
        effects.extend(app.preload_effects());
        run_effects(
            effects,
            &client,
            user_id,
            &tx,
            &mut playback,
            views_file,
            max_bitrate,
        );
    }
}

/// Wait this long before fetching an image, in case the selection moves on.
const IMAGE_DEBOUNCE: Duration = Duration::from_millis(150);

/// Items shown in a home section or in search results.
const SECTION_LIMIT: u32 = 100;

async fn fetch_section(
    client: &Client,
    user_id: &str,
    section: Section,
) -> Result<ItemsResult<BaseItem>> {
    match section {
        Section::ContinueWatching => client.continue_watching(user_id, SECTION_LIMIT).await,
        Section::NextUp => client.next_up(user_id, SECTION_LIMIT).await,
        Section::RecentlyAdded => {
            let items = client.latest(user_id, None, SECTION_LIMIT).await?;
            Ok(ItemsResult {
                total_record_count: items.len() as u32,
                items,
            })
        }
        Section::Favorites => client.favorites(user_id, SECTION_LIMIT).await,
    }
}

/// Most items queued at once when playing a whole album, season or playlist.
const QUEUE_LIMIT: u32 = 1000;

/// The playback running in the background, if any.
struct ActivePlayback {
    controls: mpsc::UnboundedSender<PlayerControl>,
    /// Forwards player events to the app; ends after the last event.
    forwarder: tokio::task::JoinHandle<()>,
}

/// Stop mpv and give the session a moment to report the position to the server.
async fn stop_playback(playback: Option<ActivePlayback>) {
    if let Some(p) = playback.filter(|p| !p.forwarder.is_finished()) {
        let _ = p.controls.send(PlayerControl::Stop);
        let _ = tokio::time::timeout(Duration::from_secs(5), p.forwarder).await;
    }
}

/// Spawn a task per effect; each sends its result back over `tx`.
fn run_effects(
    effects: Vec<Effect>,
    client: &Client,
    user_id: &str,
    tx: &mpsc::UnboundedSender<AppEvent>,
    playback: &mut Option<ActivePlayback>,
    views_file: &Path,
    max_bitrate: u64,
) {
    // every request plays at the configured limit
    let request =
        |item: &BaseItem| PlayRequest::from_item(user_id, item).with_max_bitrate(max_bitrate);
    for effect in effects {
        match effect {
            Effect::FetchGenres { parent_id } => {
                let (client, user_id, tx) = (client.clone(), user_id.to_string(), tx.clone());
                tokio::spawn(async move {
                    let result = client
                        .genres(&user_id, &parent_id)
                        .await
                        .map_err(|e| format!("{e:#}"));
                    let _ = tx.send(AppEvent::Genres { parent_id, result });
                });
            }
            Effect::SaveViews(views) => {
                // small file; a failure only loses the remembered choice
                let _ = crate::config::save_views(views_file, &views);
            }
            Effect::FetchTracks { item_id } => {
                let (client, user_id, tx) = (client.clone(), user_id.to_string(), tx.clone());
                tokio::spawn(async move {
                    let result = client
                        .media_streams(&user_id, &item_id)
                        .await
                        .map_err(|e| format!("{e:#}"));
                    let _ = tx.send(AppEvent::Tracks { item_id, result });
                });
            }
            Effect::Play { item, tracks } => {
                let mut options = PlayerOptions::default();
                if is_audio(&item) {
                    // Music plays from the terminal: no window (not even for cover art).
                    options.extra_args.push("--no-video".into());
                    // Open the preloaded next track early, so it starts without a gap.
                    options.extra_args.push("--prefetch-playlist=yes".into());
                }
                let mut handle = player::spawn_playback(
                    client.clone(),
                    match tracks {
                        Some(t) => {
                            request(&item).with_tracks(t.media_source_id, t.audio, t.subtitle)
                        }
                        None => request(&item),
                    },
                    options,
                );
                let controls = handle.controls();
                let tx = tx.clone();
                let forwarder = tokio::spawn(async move {
                    while let Some(event) = handle.events.recv().await {
                        let _ = tx.send(AppEvent::Playback(event));
                    }
                });
                *playback = Some(ActivePlayback {
                    controls,
                    forwarder,
                });
            }
            Effect::WaitImage { key } => {
                let tx = tx.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(IMAGE_DEBOUNCE).await;
                    let _ = tx.send(AppEvent::ImageDue(key));
                });
            }
            Effect::FetchImage { key } => {
                let (client, tx) = (client.clone(), tx.clone());
                tokio::spawn(async move {
                    let result = async {
                        let bytes = client.primary_image(&key.item_id, key.size.max()).await?;
                        // decoding is CPU work: keep it off the async threads
                        let image =
                            tokio::task::spawn_blocking(move || image::load_from_memory(&bytes))
                                .await??;
                        anyhow::Ok(Box::new(image))
                    }
                    .await
                    .map_err(|e| format!("{e:#}"));
                    let _ = tx.send(AppEvent::Image { key, result });
                });
            }
            Effect::Preload { item } => {
                if let Some(p) = playback.as_ref() {
                    let request = item.map(|i| Box::new(request(&i)));
                    let _ = p.controls.send(PlayerControl::Preload(request));
                }
            }
            Effect::Control(control) => {
                if let Some(p) = playback.as_ref() {
                    let _ = p.controls.send(control);
                }
            }
            Effect::NextEpisode {
                series_id,
                episode_id,
            } => {
                let (client, user_id, tx) = (client.clone(), user_id.to_string(), tx.clone());
                tokio::spawn(async move {
                    let result = client
                        .next_episode(&user_id, &series_id, &episode_id)
                        .await
                        .map(|next| next.map(Box::new))
                        .map_err(|e| format!("{e:#}"));
                    let _ = tx.send(AppEvent::NextEpisode(result));
                });
            }
            Effect::FetchQueue { source } => {
                let (client, user_id, tx) = (client.clone(), user_id.to_string(), tx.clone());
                tokio::spawn(async move {
                    let result = fetch(&client, &user_id, &source, 0, QUEUE_LIMIT)
                        .await
                        .map(|page| page.items)
                        .map_err(|e| format!("{e:#}"));
                    let _ = tx.send(AppEvent::Queue(result));
                });
            }
            Effect::Fetch {
                level_id,
                source,
                start_index,
                limit,
            } => {
                let (client, user_id, tx) = (client.clone(), user_id.to_string(), tx.clone());
                tokio::spawn(async move {
                    let result = fetch(&client, &user_id, &source, start_index, limit)
                        .await
                        .map_err(|e| format!("{e:#}"));
                    // the receiver is gone only when the TUI has exited
                    let _ = tx.send(AppEvent::Page {
                        level_id,
                        start_index,
                        result,
                    });
                });
            }
            Effect::SetUserData { item_id, change } => {
                let (client, user_id, tx) = (client.clone(), user_id.to_string(), tx.clone());
                tokio::spawn(async move {
                    let result = match change {
                        UserDataChange::Played(on) => {
                            client.set_played(&user_id, &item_id, on).await
                        }
                        UserDataChange::Favorite(on) => {
                            client.set_favorite(&user_id, &item_id, on).await
                        }
                    }
                    .map_err(|e| format!("{e:#}"));
                    let _ = tx.send(AppEvent::UserData {
                        item_id,
                        change,
                        result,
                    });
                });
            }
        }
    }
}

async fn fetch(
    client: &Client,
    user_id: &str,
    source: &Source,
    start_index: u32,
    limit: u32,
) -> Result<ItemsResult<BaseItem>> {
    match source {
        Source::Home => client.user_views(user_id).await.map(home_page),
        Source::Section(section) => fetch_section(client, user_id, *section).await,
        Source::Search { term } => client.search(user_id, term, SECTION_LIMIT).await,
        Source::Children { parent_id, view } => {
            client
                .items(user_id, parent_id, view, start_index, limit)
                .await
        }
        Source::Seasons { series_id } => client.seasons(user_id, series_id).await,
        Source::Tracks { album_id } => {
            client
                .album_tracks(user_id, album_id, start_index, limit)
                .await
        }
        Source::Genres { parent_id } => {
            client
                .genre_list(user_id, parent_id, start_index, limit)
                .await
        }
        Source::Genre(genre) => client.genre_items(user_id, genre, start_index, limit).await,
        Source::ArtistAlbums { artist_id } => {
            client
                .artist_albums(user_id, artist_id, start_index, limit)
                .await
        }
        Source::Episodes {
            series_id,
            season_id,
        } => {
            client
                .episodes(user_id, series_id, Some(season_id), start_index, limit)
                .await
        }
    }
}
