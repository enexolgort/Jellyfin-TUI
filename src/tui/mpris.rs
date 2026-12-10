//! MPRIS over D-Bus (Linux): status bars, media keys and `playerctl` see what plays
//! and can control it.
//!
//! The app pushes a [`MediaState`] snapshot after every update; a background task
//! turns changes into `PropertiesChanged` / `Seeked` signals. Commands from the bus
//! come back as [`AppEvent::Remote`] and go through the same code as the keyboard.
//!
//! The cover is written to a private file (`$XDG_RUNTIME_DIR`) and shared as a
//! `file://` URL: a server image URL would need the access token, and every app
//! on the session bus can read the metadata.

use super::app::{AppEvent, Repeat};
use super::media::{MediaState, Remote};
use crate::api::Client;
use crate::api::images::MaxSize;
use mpris_server::zbus::{self, fdo};
use mpris_server::{
    LoopStatus, Metadata, PlaybackRate, PlaybackStatus, PlayerInterface, Property, RootInterface,
    Server, Signal, Time, TrackId, Volume,
};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;
use tokio::sync::{mpsc, watch};

/// The bus name is `org.mpris.MediaPlayer2.<BUS_NAME>` (or `….instance<pid>` if
/// another jellyfin-tui already has it).
const BUS_NAME: &str = "jellyfin_tui";

/// A position this far from where playback should be counts as a seek (seconds).
const SEEK_JUMP: f64 = 1.5;

/// Cover size shared with other apps.
const ART_SIZE: MaxSize = MaxSize {
    width: 600,
    height: 600,
};

/// Handle to the MPRIS task; dropping it unregisters the player.
pub struct Mpris {
    state: watch::Sender<MediaState>,
    task: tokio::task::JoinHandle<()>,
}

impl Mpris {
    /// Start serving MPRIS. Without a session bus (SSH, no desktop) it does nothing.
    pub fn spawn(client: Client, events: mpsc::UnboundedSender<AppEvent>) -> Self {
        let (state, rx) = watch::channel(MediaState::default());
        let task = tokio::spawn(serve(client, events, rx));
        Self { state, task }
    }

    /// Unregister and delete the shared cover before the program exits.
    pub async fn close(self) {
        drop(self.state);
        let _ = tokio::time::timeout(std::time::Duration::from_millis(500), self.task).await;
    }

    /// Publish the current playback state (cheap when nothing changed).
    pub fn update(&self, state: MediaState) {
        self.state.send_if_modified(|current| {
            if *current == state {
                false
            } else {
                *current = state;
                true
            }
        });
    }
}

/// What the D-Bus getters answer from.
#[derive(Default)]
struct Shared {
    state: MediaState,
    /// When `state.position` was reported, to extrapolate between reports.
    reported_at: Option<Instant>,
    art_url: Option<String>,
}

impl Shared {
    /// Seconds, extrapolated while playing.
    fn position(&self) -> f64 {
        let mut position = self.state.position;
        if self.state.track.is_some() && !self.state.paused {
            position += self.reported_at.map_or(0.0, |t| t.elapsed().as_secs_f64());
        }
        match self.state.track.as_ref().and_then(|t| t.duration) {
            Some(duration) => position.min(duration),
            None => position,
        }
    }

    fn playback_status(&self) -> PlaybackStatus {
        match &self.state.track {
            None => PlaybackStatus::Stopped,
            Some(_) if self.state.paused => PlaybackStatus::Paused,
            Some(_) => PlaybackStatus::Playing,
        }
    }

    fn metadata(&self) -> Metadata {
        let mut metadata = Metadata::new();
        let Some(track) = &self.state.track else {
            metadata.set_trackid(Some(TrackId::NO_TRACK));
            return metadata;
        };
        metadata.set_trackid(track_id(&track.item_id));
        metadata.set_title(Some(track.title.clone()));
        if !track.artists.is_empty() {
            metadata.set_artist(Some(track.artists.clone()));
        }
        if !track.album_artists.is_empty() {
            metadata.set_album_artist(Some(track.album_artists.clone()));
        }
        metadata.set_album(track.album.clone());
        metadata.set_track_number(track.track_number);
        metadata.set_length(track.duration.map(seconds_to_time));
        metadata.set_art_url(self.art_url.clone());
        metadata
    }
}

/// `/org/jellyfin_tui/item/<id>`; Jellyfin ids are hex, anything else becomes `_`.
fn track_id(item_id: &str) -> Option<TrackId> {
    let clean: String = item_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    TrackId::try_from(format!("/org/jellyfin_tui/item/{clean}")).ok()
}

fn seconds_to_time(seconds: f64) -> Time {
    Time::from_micros((seconds * 1_000_000.0) as i64)
}

fn time_to_seconds(time: Time) -> f64 {
    time.as_micros() as f64 / 1_000_000.0
}

fn loop_status(repeat: Repeat) -> LoopStatus {
    match repeat {
        Repeat::Off => LoopStatus::None,
        Repeat::One => LoopStatus::Track,
        Repeat::All => LoopStatus::Playlist,
    }
}

fn repeat_of(status: LoopStatus) -> Repeat {
    match status {
        LoopStatus::None => Repeat::Off,
        LoopStatus::Track => Repeat::One,
        LoopStatus::Playlist => Repeat::All,
    }
}

/// The D-Bus object: getters read [`Shared`], methods send [`Remote`] commands.
struct Imp {
    shared: Arc<Mutex<Shared>>,
    events: mpsc::UnboundedSender<AppEvent>,
}

impl Imp {
    fn shared(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn send(&self, command: Remote) -> fdo::Result<()> {
        self.events
            .send(AppEvent::Remote(command))
            .map_err(|_| fdo::Error::Failed("jellyfin-tui is closing".into()))
    }

    fn playing(&self) -> bool {
        self.shared().state.track.is_some()
    }
}

impl RootInterface for Imp {
    async fn raise(&self) -> fdo::Result<()> {
        Ok(())
    }
    async fn quit(&self) -> fdo::Result<()> {
        Ok(())
    }
    async fn can_quit(&self) -> fdo::Result<bool> {
        Ok(false)
    }
    async fn fullscreen(&self) -> fdo::Result<bool> {
        Ok(false)
    }
    async fn set_fullscreen(&self, _fullscreen: bool) -> zbus::Result<()> {
        Ok(())
    }
    async fn can_set_fullscreen(&self) -> fdo::Result<bool> {
        Ok(false)
    }
    async fn can_raise(&self) -> fdo::Result<bool> {
        Ok(false)
    }
    async fn has_track_list(&self) -> fdo::Result<bool> {
        Ok(false)
    }
    async fn identity(&self) -> fdo::Result<String> {
        Ok("Jellyfin TUI".into())
    }
    async fn desktop_entry(&self) -> fdo::Result<String> {
        Ok(String::new())
    }
    async fn supported_uri_schemes(&self) -> fdo::Result<Vec<String>> {
        Ok(Vec::new())
    }
    async fn supported_mime_types(&self) -> fdo::Result<Vec<String>> {
        Ok(Vec::new())
    }
}

impl PlayerInterface for Imp {
    async fn next(&self) -> fdo::Result<()> {
        self.send(Remote::Next)
    }
    async fn previous(&self) -> fdo::Result<()> {
        self.send(Remote::Previous)
    }
    async fn pause(&self) -> fdo::Result<()> {
        self.send(Remote::Pause)
    }
    async fn play_pause(&self) -> fdo::Result<()> {
        self.send(Remote::PlayPause)
    }
    async fn stop(&self) -> fdo::Result<()> {
        self.send(Remote::Stop)
    }
    async fn play(&self) -> fdo::Result<()> {
        self.send(Remote::Play)
    }
    async fn seek(&self, offset: Time) -> fdo::Result<()> {
        self.send(Remote::SeekBy(time_to_seconds(offset)))
    }
    async fn set_position(&self, track: TrackId, position: Time) -> fdo::Result<()> {
        let item_id = self
            .shared()
            .state
            .track
            .as_ref()
            .filter(|t| track_id(&t.item_id).as_ref() == Some(&track))
            .map(|t| t.item_id.clone());
        match item_id {
            // per the spec, a stale track id or a negative position is ignored
            Some(item_id) if !position.is_negative() => self.send(Remote::SeekTo {
                item_id,
                seconds: time_to_seconds(position),
            }),
            _ => Ok(()),
        }
    }
    async fn open_uri(&self, _uri: String) -> fdo::Result<()> {
        Err(fdo::Error::NotSupported(
            "opening URIs is not supported".into(),
        ))
    }
    async fn playback_status(&self) -> fdo::Result<PlaybackStatus> {
        Ok(self.shared().playback_status())
    }
    async fn loop_status(&self) -> fdo::Result<LoopStatus> {
        Ok(loop_status(self.shared().state.repeat))
    }
    async fn set_loop_status(&self, status: LoopStatus) -> zbus::Result<()> {
        self.send(Remote::Repeat(repeat_of(status)))?;
        Ok(())
    }
    async fn rate(&self) -> fdo::Result<PlaybackRate> {
        Ok(1.0)
    }
    async fn set_rate(&self, _rate: PlaybackRate) -> zbus::Result<()> {
        Ok(())
    }
    async fn shuffle(&self) -> fdo::Result<bool> {
        Ok(self.shared().state.shuffle)
    }
    async fn set_shuffle(&self, shuffle: bool) -> zbus::Result<()> {
        self.send(Remote::Shuffle(shuffle))?;
        Ok(())
    }
    async fn metadata(&self) -> fdo::Result<Metadata> {
        Ok(self.shared().metadata())
    }
    async fn volume(&self) -> fdo::Result<Volume> {
        Ok(1.0)
    }
    async fn set_volume(&self, _volume: Volume) -> zbus::Result<()> {
        Ok(())
    }
    async fn position(&self) -> fdo::Result<Time> {
        Ok(seconds_to_time(self.shared().position()))
    }
    async fn minimum_rate(&self) -> fdo::Result<PlaybackRate> {
        Ok(1.0)
    }
    async fn maximum_rate(&self) -> fdo::Result<PlaybackRate> {
        Ok(1.0)
    }
    async fn can_go_next(&self) -> fdo::Result<bool> {
        Ok(self.playing())
    }
    async fn can_go_previous(&self) -> fdo::Result<bool> {
        Ok(self.playing())
    }
    async fn can_play(&self) -> fdo::Result<bool> {
        Ok(self.playing())
    }
    async fn can_pause(&self) -> fdo::Result<bool> {
        Ok(self.playing())
    }
    async fn can_seek(&self) -> fdo::Result<bool> {
        Ok(self
            .shared()
            .state
            .track
            .as_ref()
            .is_some_and(|t| t.duration.is_some()))
    }
    async fn can_control(&self) -> fdo::Result<bool> {
        Ok(true)
    }
}

/// The cover file currently shared, removed when replaced or on exit.
struct ArtFile(Option<PathBuf>);

impl ArtFile {
    fn replace(&mut self, path: Option<PathBuf>) {
        if let Some(old) = std::mem::replace(&mut self.0, path) {
            let _ = std::fs::remove_file(old);
        }
    }
}

impl Drop for ArtFile {
    fn drop(&mut self) {
        self.replace(None);
    }
}

/// A new file name each time, so clients that cache by URL show the new cover.
fn art_path(counter: u64) -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|d| d.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    dir.join(format!(
        "jellyfin-tui-cover-{}-{counter}.png",
        std::process::id()
    ))
}

/// Download the cover and store it as PNG (any image viewer reads it).
async fn fetch_art(client: Client, item_id: String, path: PathBuf) -> Option<PathBuf> {
    let bytes = client.primary_image(&item_id, ART_SIZE).await.ok()?;
    tokio::task::spawn_blocking(move || {
        let image = image::load_from_memory(&bytes).ok()?;
        image
            .save_with_format(&path, image::ImageFormat::Png)
            .ok()?;
        Some(path)
    })
    .await
    .ok()
    .flatten()
}

async fn register(imp: impl Fn() -> Imp) -> Option<Server<Imp>> {
    if let Ok(server) = Server::new(BUS_NAME, imp()).await {
        return Some(server);
    }
    let instance = format!("{BUS_NAME}.instance{}", std::process::id());
    Server::new(&instance, imp()).await.ok()
}

async fn serve(
    client: Client,
    events: mpsc::UnboundedSender<AppEvent>,
    mut updates: watch::Receiver<MediaState>,
) {
    let shared = Arc::new(Mutex::new(Shared::default()));
    let make_imp = || Imp {
        shared: shared.clone(),
        events: events.clone(),
    };
    let Some(server) = register(make_imp).await else {
        return; // no session bus: run without MPRIS
    };
    let lock = || shared.lock().unwrap_or_else(|e| e.into_inner());

    let (art_tx, mut art_rx) = mpsc::unbounded_channel::<(String, Option<PathBuf>)>();
    let mut art_file = ArtFile(None);
    let mut art_counter = 0u64;
    let mut art_for: Option<String> = None;

    loop {
        tokio::select! {
            changed = updates.changed() => {
                if changed.is_err() {
                    break; // the app is closing
                }
                let state = updates.borrow_and_update().clone();
                let mut properties = Vec::new();
                let seeked;
                {
                    let mut current = lock();
                    let previous = current.state.clone();
                    let same_item = matches!(
                        (&previous.track, &state.track),
                        (Some(a), Some(b)) if a.item_id == b.item_id
                    );
                    seeked = same_item && (state.position - current.position()).abs() > SEEK_JUMP;

                    if previous.track != state.track {
                        let wanted = state.track.as_ref().and_then(|t| t.art_item_id.clone());
                        if wanted != art_for {
                            art_for = wanted.clone();
                            current.art_url = None;
                            art_file.replace(None);
                            if let Some(item_id) = wanted {
                                art_counter += 1;
                                let (client, tx, path) =
                                    (client.clone(), art_tx.clone(), art_path(art_counter));
                                tokio::spawn(async move {
                                    let saved = fetch_art(client, item_id.clone(), path).await;
                                    let _ = tx.send((item_id, saved));
                                });
                            }
                        }
                    }
                    current.state = state.clone();
                    current.reported_at = Some(Instant::now());

                    if previous.track != state.track {
                        let playing = state.track.is_some();
                        properties.push(Property::Metadata(current.metadata()));
                        properties.extend([
                            Property::CanGoNext(playing),
                            Property::CanGoPrevious(playing),
                            Property::CanPlay(playing),
                            Property::CanPause(playing),
                            Property::CanSeek(
                                state.track.as_ref().is_some_and(|t| t.duration.is_some()),
                            ),
                        ]);
                    }
                    if previous.track.is_some() != state.track.is_some()
                        || previous.paused != state.paused
                    {
                        properties.push(Property::PlaybackStatus(current.playback_status()));
                    }
                    if previous.shuffle != state.shuffle {
                        properties.push(Property::Shuffle(state.shuffle));
                    }
                    if previous.repeat != state.repeat {
                        properties.push(Property::LoopStatus(loop_status(state.repeat)));
                    }
                }
                if !properties.is_empty() {
                    let _ = server.properties_changed(properties).await;
                }
                if seeked {
                    let position = seconds_to_time(state.position);
                    let _ = server.emit(Signal::Seeked { position }).await;
                }
            }
            Some((item_id, saved)) = art_rx.recv() => {
                let Some(path) = saved else { continue };
                if art_for.as_deref() != Some(item_id.as_str()) {
                    let _ = std::fs::remove_file(path); // the track changed meanwhile
                    continue;
                }
                let metadata = {
                    let mut current = lock();
                    current.art_url = url::Url::from_file_path(&path).ok().map(String::from);
                    current.metadata()
                };
                art_file.replace(Some(path));
                let _ = server.properties_changed([Property::Metadata(metadata)]).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::media::MediaTrack;

    fn track(id: &str) -> MediaTrack {
        MediaTrack {
            item_id: id.into(),
            title: "Song".into(),
            artists: vec!["Artist".into()],
            album: Some("Album".into()),
            duration: Some(200.0),
            ..Default::default()
        }
    }

    #[test]
    fn track_ids_are_valid_object_paths() {
        let id = track_id("a1b2c3d4e5f60718293a4b5c6d7e8f90").unwrap();
        assert_eq!(
            id.as_str(),
            "/org/jellyfin_tui/item/a1b2c3d4e5f60718293a4b5c6d7e8f90"
        );
        let odd = track_id("../x y-z").unwrap();
        assert_eq!(odd.as_str(), "/org/jellyfin_tui/item/___x_y_z");
    }

    #[test]
    fn metadata_and_status_follow_the_state() {
        let mut shared = Shared::default();
        assert_eq!(shared.playback_status(), PlaybackStatus::Stopped);
        assert_eq!(shared.metadata().trackid(), Some(TrackId::NO_TRACK));

        shared.state.track = Some(track("abc"));
        shared.art_url = Some("file:///run/user/1000/cover.png".into());
        let m = shared.metadata();
        assert_eq!(m.title(), Some("Song"));
        assert_eq!(m.artist(), Some(vec!["Artist".to_string()]));
        assert_eq!(m.album(), Some("Album"));
        assert_eq!(m.length(), Some(Time::from_secs(200)));
        assert_eq!(
            m.art_url().as_deref(),
            Some("file:///run/user/1000/cover.png")
        );
        assert_eq!(shared.playback_status(), PlaybackStatus::Playing);
        shared.state.paused = true;
        assert_eq!(shared.playback_status(), PlaybackStatus::Paused);
    }

    #[test]
    fn position_is_extrapolated_while_playing_and_capped() {
        let mut shared = Shared {
            state: MediaState {
                track: Some(track("abc")),
                position: 199.0,
                ..Default::default()
            },
            reported_at: Some(Instant::now() - std::time::Duration::from_secs(5)),
            art_url: None,
        };
        assert_eq!(shared.position(), 200.0, "capped at the duration");
        shared.state.position = 10.0;
        assert!((shared.position() - 15.0).abs() < 0.5);
        shared.state.paused = true;
        assert_eq!(shared.position(), 10.0, "paused: no extrapolation");
    }

    #[test]
    fn repeat_maps_both_ways() {
        for repeat in [Repeat::Off, Repeat::All, Repeat::One] {
            assert_eq!(repeat_of(loop_status(repeat)), repeat);
        }
    }

    async fn playerctl(args: &[&str]) -> String {
        let out = tokio::process::Command::new("playerctl")
            .args(["--player", BUS_NAME])
            .args(args)
            .output()
            .await
            .expect("playerctl");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// Poll `check` for up to 5 s.
    async fn eventually<F, Fut>(what: &str, mut check: F)
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = bool>,
    {
        for _ in 0..100 {
            if check().await {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("timed out waiting for {what}");
    }

    async fn next_remote(rx: &mut mpsc::UnboundedReceiver<AppEvent>) -> Remote {
        let event = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
            .await
            .expect("a command")
            .expect("open channel");
        match event {
            AppEvent::Remote(r) => r,
            _ => panic!("expected a remote command"),
        }
    }

    /// Registers on the session bus and drives it with playerctl. Run it on a
    /// private bus only, never the desktop's:
    /// `JELLYFIN_TUI_DBUS_TEST=1 dbus-run-session -- cargo test -- --ignored mpris`
    #[tokio::test]
    #[ignore = "needs dbus-run-session and playerctl"]
    async fn mpris_on_a_private_bus() {
        if std::env::var_os("JELLYFIN_TUI_DBUS_TEST").is_none() {
            eprintln!("skipped: set JELLYFIN_TUI_DBUS_TEST=1 and run under dbus-run-session");
            return;
        }
        use crate::api::test_server::{Route, TestServer};
        let mut png = Vec::new();
        image::DynamicImage::new_rgb8(8, 8)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let server = TestServer::start(vec![Route::bytes(
            "GET",
            "/Items/al1/Images/Primary",
            "image/png",
            png,
        )])
        .await;
        let client = Client::new(&server.url(), "dev")
            .unwrap()
            .with_token("secret-token");
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mpris = Mpris::spawn(client, tx);

        eventually("registration", || async {
            playerctl(&["status"]).await == "Stopped"
        })
        .await;

        mpris.update(MediaState {
            track: Some(MediaTrack {
                art_item_id: Some("al1".into()),
                track_number: Some(3),
                ..track("t1")
            }),
            position: 30.0,
            ..Default::default()
        });
        eventually("the cover", || async {
            playerctl(&["metadata", "mpris:artUrl"])
                .await
                .starts_with("file://")
        })
        .await;
        let format = "{{title}}|{{artist}}|{{album}}|{{xesam:trackNumber}}|{{mpris:length}}|{{mpris:trackid}}";
        assert_eq!(
            playerctl(&["metadata", "--format", format]).await,
            "Song|Artist|Album|3|200000000|'/org/jellyfin_tui/item/t1'"
        );
        assert_eq!(playerctl(&["status"]).await, "Playing");
        let position: f64 = playerctl(&["position"]).await.parse().unwrap();
        assert!((30.0..32.0).contains(&position), "{position}");

        let art = playerctl(&["metadata", "mpris:artUrl"]).await;
        assert!(
            !art.contains("secret-token") && !art.contains("http"),
            "{art}"
        );
        let art_path = url::Url::parse(&art).unwrap().to_file_path().unwrap();
        assert_eq!(&std::fs::read(&art_path).unwrap()[1..4], b"PNG");

        // commands come back as Remote events, like the media keys send them
        for (args, expected) in [
            (vec!["play-pause"], Remote::PlayPause),
            (vec!["next"], Remote::Next),
            (vec!["previous"], Remote::Previous),
            (vec!["pause"], Remote::Pause),
            (vec!["stop"], Remote::Stop),
            (vec!["position", "5+"], Remote::SeekBy(5.0)),
            (
                vec!["position", "50"],
                Remote::SeekTo {
                    item_id: "t1".into(),
                    seconds: 50.0,
                },
            ),
            (vec!["shuffle", "On"], Remote::Shuffle(true)),
            (vec!["loop", "Track"], Remote::Repeat(Repeat::One)),
        ] {
            playerctl(&args).await;
            assert_eq!(next_remote(&mut rx).await, expected, "{args:?}");
        }

        // paused, then another track without a cover: the old file goes away
        mpris.update(MediaState {
            track: Some(track("t1")),
            position: 30.0,
            paused: true,
            ..Default::default()
        });
        eventually("paused", || async {
            playerctl(&["status"]).await == "Paused"
        })
        .await;
        mpris.update(MediaState {
            track: Some(track("t2")),
            ..Default::default()
        });
        eventually("the next track", || async {
            playerctl(&["metadata", "mpris:trackid"])
                .await
                .ends_with("/t2'")
        })
        .await;
        assert!(!art_path.exists(), "old cover removed");
        assert_eq!(playerctl(&["metadata", "mpris:artUrl"]).await, "");

        // closing the app unregisters the player
        mpris.close().await;
        eventually("unregistering", || async {
            playerctl(&["status"]).await.is_empty()
        })
        .await;
    }
}
