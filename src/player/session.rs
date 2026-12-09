//! A playback session: PlaybackInfo → mpv → progress reports → Stopped.
//!
//! UI-agnostic: status goes out on a channel of [`PlaybackEvent`]s and the
//! player is driven with [`PlayerControl`]s. The TUI runs it in a background
//! task via [`spawn_playback`].

use super::ipc::{EndReason, MpvCommand, MpvIpc, PlayerEvent, SeekMode};
use super::mpv::{LaunchSpec, MpvProcess, PlayerOptions};
use crate::api::Client;
use crate::api::models::BaseItem;
use crate::api::playback::{
    DEFAULT_MAX_STREAMING_BITRATE, PlayMethod, PlaybackInfoOptions, PlaybackReport, ProgressEvent,
    SelectedStream, seconds_to_ticks, ticks_to_seconds,
};
use anyhow::Result;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// How often progress is reported while playing.
pub const PROGRESS_INTERVAL: Duration = Duration::from_secs(10);

/// What to play.
#[derive(Debug, Clone)]
pub struct PlayRequest {
    pub user_id: String,
    pub item_id: String,
    /// Window title in mpv; the item id when empty.
    pub title: String,
    /// The item's `MediaType` (`Video`, `Audio`); picks `/Audio` vs `/Videos`.
    pub media_type: Option<String>,
    /// Start position; `None` or 0 plays from the beginning.
    pub resume_ticks: Option<i64>,
    pub max_streaming_bitrate: u64,
    pub media_source_id: Option<String>,
}

impl PlayRequest {
    pub fn new(user_id: &str, item_id: &str) -> Self {
        Self {
            user_id: user_id.to_string(),
            item_id: item_id.to_string(),
            title: String::new(),
            media_type: None,
            resume_ticks: None,
            max_streaming_bitrate: DEFAULT_MAX_STREAMING_BITRATE,
            media_source_id: None,
        }
    }

    /// Title, media type and resume position taken from the item.
    pub fn from_item(user_id: &str, item: &BaseItem) -> Self {
        let resume = item
            .user_data
            .as_ref()
            .map(|d| d.playback_position_ticks)
            .filter(|t| *t > 0);
        Self {
            title: display_title(item),
            media_type: item.media_type.clone(),
            resume_ticks: resume,
            ..Self::new(user_id, &item.id)
        }
    }
}

/// `Series - S01E02 - Name` for episodes, `Name (Year)` for movies, else `Name`.
pub fn display_title(item: &BaseItem) -> String {
    match (
        &item.series_name,
        item.parent_index_number,
        item.index_number,
    ) {
        (Some(series), Some(season), Some(episode)) => {
            format!("{series} - S{season:02}E{episode:02} - {}", item.name)
        }
        (Some(series), _, _) => format!("{series} - {}", item.name),
        _ => match item.production_year {
            Some(year) if item.item_type.as_deref() == Some("Movie") => {
                format!("{} ({year})", item.name)
            }
            _ => item.name.clone(),
        },
    }
}

/// Status updates for the UI.
#[derive(Debug, Clone, PartialEq)]
pub enum PlaybackEvent {
    /// A source was chosen and mpv is being launched.
    Starting {
        method: PlayMethod,
        media_source_id: String,
    },
    /// mpv opened the stream.
    Started {
        duration: Option<f64>,
    },
    /// Position update (seconds), at most about once per second of playback.
    Position {
        position: f64,
        duration: Option<f64>,
        paused: bool,
    },
    Paused(bool),
    /// A seek finished at `position` seconds.
    Seeked {
        position: f64,
    },
    /// Something non-fatal failed (a server report, an mpv command); playback continues.
    Warning(String),
    /// Playback is over (sent by [`spawn_playback`] only).
    Finished(PlaybackOutcome),
    /// Playback could not start or failed (sent by [`spawn_playback`] only).
    Failed(String),
}

/// Commands from the UI.
#[derive(Debug, Clone, PartialEq)]
pub enum PlayerControl {
    SetPause(bool),
    TogglePause,
    /// Seek by `seconds` (relative) or to `seconds` (absolute).
    Seek {
        seconds: f64,
        relative: bool,
    },
    /// Quit mpv; Stopped is reported as usual.
    Stop,
}

/// How playback ended.
#[derive(Debug, Clone, PartialEq)]
pub struct PlaybackOutcome {
    pub item_id: String,
    /// Last known position, as reported in `Stopped`.
    pub position_ticks: i64,
    pub runtime_ticks: Option<i64>,
    /// mpv reached the end of the file.
    pub reached_end: bool,
    pub method: PlayMethod,
    /// mpv's error if the file failed to play (e.g. network error).
    pub error: Option<String>,
    /// Whether the `Stopped` report reached the server.
    pub stopped_reported: bool,
}

/// Handle to a playback running in a background task.
pub struct PlaybackHandle {
    pub events: mpsc::UnboundedReceiver<PlaybackEvent>,
    controls: mpsc::UnboundedSender<PlayerControl>,
    pub task: JoinHandle<Result<PlaybackOutcome>>,
}

impl PlaybackHandle {
    /// Send a command; returns false if playback is already over.
    pub fn send(&self, control: PlayerControl) -> bool {
        self.controls.send(control).is_ok()
    }

    pub fn toggle_pause(&self) -> bool {
        self.send(PlayerControl::TogglePause)
    }

    pub fn seek_relative(&self, seconds: f64) -> bool {
        self.send(PlayerControl::Seek {
            seconds,
            relative: true,
        })
    }

    pub fn stop(&self) -> bool {
        self.send(PlayerControl::Stop)
    }

    pub fn controls(&self) -> mpsc::UnboundedSender<PlayerControl> {
        self.controls.clone()
    }
}

/// Start playback in a background task. Events (ending with `Finished` or
/// `Failed`) arrive on `handle.events`; the outcome is also the task's result.
/// Aborting the task kills mpv and still reports `Stopped` (best effort).
pub fn spawn_playback(
    client: Client,
    request: PlayRequest,
    options: PlayerOptions,
) -> PlaybackHandle {
    let (event_tx, events) = mpsc::unbounded_channel();
    let (controls, control_rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        let result = run_playback(&client, &request, &options, &event_tx, control_rx).await;
        let _ = event_tx.send(match &result {
            Ok(outcome) => PlaybackEvent::Finished(outcome.clone()),
            Err(e) => PlaybackEvent::Failed(format!("{e:#}")),
        });
        result
    });
    PlaybackHandle {
        events,
        controls,
        task,
    }
}

/// Play an item with default options and no UI: returns when mpv exits.
pub async fn play_item(
    client: &Client,
    user_id: &str,
    item_id: &str,
    resume_ticks: Option<i64>,
) -> Result<PlaybackOutcome> {
    let item = client.playback_item(user_id, item_id).await?;
    let mut request = PlayRequest::from_item(user_id, &item);
    request.resume_ticks = resume_ticks;
    let (event_tx, _events) = mpsc::unbounded_channel();
    let (_controls, control_rx) = mpsc::unbounded_channel();
    run_playback(
        client,
        &request,
        &PlayerOptions::default(),
        &event_tx,
        control_rx,
    )
    .await
}

/// Reporting state; reports `Stopped` from `Drop` if the session is
/// cancelled before it could do so itself.
struct Reporter {
    client: Client,
    report: PlaybackReport,
    started: bool,
    stopped: bool,
}

impl Reporter {
    fn snapshot(&self, event: Option<ProgressEvent>) -> PlaybackReport {
        PlaybackReport {
            event_name: event,
            ..self.report.clone()
        }
    }

    async fn start(&mut self, events: &mpsc::UnboundedSender<PlaybackEvent>) {
        self.started = true;
        let report = self.snapshot(None);
        if let Err(e) = self.client.report_playback_start(&report).await {
            let _ = events.send(PlaybackEvent::Warning(format!("{e:#}")));
        }
    }

    async fn progress(
        &mut self,
        event: ProgressEvent,
        events: &mpsc::UnboundedSender<PlaybackEvent>,
    ) {
        if !self.started || self.stopped {
            return;
        }
        let report = self.snapshot(Some(event));
        if let Err(e) = self.client.report_playback_progress(&report).await {
            let _ = events.send(PlaybackEvent::Warning(format!("{e:#}")));
        }
    }

    async fn stop(&mut self, events: &mpsc::UnboundedSender<PlaybackEvent>) -> bool {
        self.stopped = true;
        let report = self.snapshot(None);
        match self.client.report_playback_stopped(&report).await {
            Ok(()) => true,
            Err(e) => {
                let _ = events.send(PlaybackEvent::Warning(format!("{e:#}")));
                false
            }
        }
    }
}

impl Drop for Reporter {
    fn drop(&mut self) {
        if self.stopped {
            return;
        }
        // Cancelled mid-playback: report Stopped from a detached task.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let client = self.client.clone();
            let report = self.snapshot(None);
            runtime.spawn(async move {
                let _ = client.report_playback_stopped(&report).await;
            });
        }
    }
}

/// Mutable view of the player.
#[derive(Debug, Default)]
struct PlayerState {
    position: f64,
    duration: Option<f64>,
    paused: bool,
    seeking: bool,
    last_emitted_second: Option<i64>,
    end: Option<(EndReason, Option<String>)>,
}

/// The full session with explicit channels. Used by [`spawn_playback`] and
/// [`play_item`]; call it directly to run playback on your own task.
pub async fn run_playback(
    client: &Client,
    request: &PlayRequest,
    options: &PlayerOptions,
    events: &mpsc::UnboundedSender<PlaybackEvent>,
    mut controls: mpsc::UnboundedReceiver<PlayerControl>,
) -> Result<PlaybackOutcome> {
    let resume_ticks = request.resume_ticks.filter(|t| *t > 0);
    let info = client
        .playback_info(
            &request.user_id,
            &request.item_id,
            &PlaybackInfoOptions {
                max_streaming_bitrate: request.max_streaming_bitrate,
                start_time_ticks: resume_ticks,
                media_source_id: request.media_source_id.clone(),
                ..Default::default()
            },
        )
        .await?;
    let stream: SelectedStream =
        client.select_stream(&request.item_id, request.media_type.as_deref(), &info)?;
    let _ = events.send(PlaybackEvent::Starting {
        method: stream.method,
        media_source_id: stream.media_source_id.clone(),
    });

    let mut reporter = Reporter {
        client: client.clone(),
        report: PlaybackReport::new(&stream, &request.item_id),
        started: false,
        // Nothing to stop until mpv is running.
        stopped: true,
    };
    reporter.report.position_ticks = resume_ticks.unwrap_or(0);

    let title = if request.title.is_empty() {
        request.item_id.as_str()
    } else {
        request.title.as_str()
    };
    // `--start` works for direct play and for HLS transcodes alike: the HLS
    // playlist covers the whole item, so mpv seeks within it.
    let spec = LaunchSpec {
        title,
        start_seconds: resume_ticks.map(ticks_to_seconds),
    };
    let (mut process, ipc, mut player_events) = MpvProcess::launch(options, &spec).await?;
    reporter.stopped = false;

    let mut state = PlayerState {
        position: resume_ticks.map(ticks_to_seconds).unwrap_or(0.0),
        ..Default::default()
    };
    if let Err(e) = ipc.observe_defaults().await {
        let _ = events.send(PlaybackEvent::Warning(format!(
            "could not observe mpv properties: {e:#}"
        )));
    }
    // Only now open the file, so no event from the start of playback is missed.
    if let Err(e) = ipc.load_file(stream.url.expose()).await {
        let _ = ipc.quit().await;
        process.finish(Duration::from_secs(2)).await;
        return Err(e.context("mpv could not open the stream"));
    }

    let mut ticker = tokio::time::interval_at(
        tokio::time::Instant::now() + PROGRESS_INTERVAL,
        PROGRESS_INTERVAL,
    );
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut controls_open = true;

    loop {
        tokio::select! {
            event = player_events.recv() => {
                let Some(event) = event else { break };
                handle_player_event(event, &mut state, &mut reporter, events).await;
            }
            control = controls.recv(), if controls_open => match control {
                Some(control) => {
                    if let Err(e) = apply_control(&ipc, control).await {
                        let _ = events.send(PlaybackEvent::Warning(format!("{e:#}")));
                    }
                }
                // The UI dropped its handle: keep playing until mpv exits.
                None => controls_open = false,
            },
            _ = ticker.tick() => {
                reporter.progress(ProgressEvent::TimeUpdate, events).await;
            }
            _ = process.child.wait() => {
                // Drain what mpv wrote before exiting, then stop.
                while let Ok(Some(event)) =
                    tokio::time::timeout(Duration::from_millis(500), player_events.recv()).await
                {
                    handle_player_event(event, &mut state, &mut reporter, events).await;
                }
                break;
            }
        }
    }
    process.finish(Duration::from_secs(3)).await;

    let runtime_ticks = stream
        .run_time_ticks
        .or_else(|| state.duration.map(seconds_to_ticks));
    let (reached_end, error) = match &state.end {
        Some((EndReason::Eof, _)) => (true, None),
        Some((EndReason::Error, err)) => (
            false,
            Some(err.clone().unwrap_or_else(|| "playback failed".into())),
        ),
        _ => (false, None),
    };
    if reached_end && let Some(runtime) = runtime_ticks {
        // time-pos stops slightly before the end; make sure the server sees it watched.
        reporter.report.position_ticks = reporter.report.position_ticks.max(runtime);
    }
    reporter.report.failed = error.is_some();
    // Also sent when mpv never opened the file, to close the play session.
    let stopped_reported = reporter.stop(events).await;

    Ok(PlaybackOutcome {
        item_id: request.item_id.clone(),
        position_ticks: reporter.report.position_ticks,
        runtime_ticks,
        reached_end,
        method: stream.method,
        error,
        stopped_reported,
    })
}

async fn apply_control(ipc: &MpvIpc, control: PlayerControl) -> Result<()> {
    match control {
        PlayerControl::SetPause(p) => ipc.set_pause(p).await,
        PlayerControl::TogglePause => ipc.request(MpvCommand::CyclePause).await.map(drop),
        PlayerControl::Seek { seconds, relative } => {
            let mode = if relative {
                SeekMode::Relative
            } else {
                SeekMode::Absolute
            };
            ipc.seek(seconds, mode).await
        }
        PlayerControl::Stop => ipc.quit().await,
    }
}

async fn mark_started(
    state: &PlayerState,
    reporter: &mut Reporter,
    events: &mpsc::UnboundedSender<PlaybackEvent>,
) {
    if !reporter.started {
        reporter.start(events).await;
        let _ = events.send(PlaybackEvent::Started {
            duration: state.duration,
        });
    }
}

async fn handle_player_event(
    event: PlayerEvent,
    state: &mut PlayerState,
    reporter: &mut Reporter,
    events: &mpsc::UnboundedSender<PlaybackEvent>,
) {
    match event {
        PlayerEvent::TimePos(Some(pos)) => {
            // mpv may load the file before our IPC connection exists, so the
            // first position (sent right after observe_property) also counts.
            mark_started(state, reporter, events).await;
            state.position = pos;
            reporter.report.position_ticks = seconds_to_ticks(pos);
            let second = pos.floor() as i64;
            if state.last_emitted_second != Some(second) {
                state.last_emitted_second = Some(second);
                let _ = events.send(PlaybackEvent::Position {
                    position: pos,
                    duration: state.duration,
                    paused: state.paused,
                });
            }
        }
        PlayerEvent::TimePos(None) => {}
        PlayerEvent::Duration(d) => state.duration = d,
        PlayerEvent::Pause(paused) => {
            let changed = state.paused != paused;
            state.paused = paused;
            reporter.report.is_paused = paused;
            if changed {
                let _ = events.send(PlaybackEvent::Paused(paused));
                let name = if paused {
                    ProgressEvent::Pause
                } else {
                    ProgressEvent::Unpause
                };
                reporter.progress(name, events).await;
            }
        }
        PlayerEvent::FileLoaded => mark_started(state, reporter, events).await,
        PlayerEvent::Seek => state.seeking = true,
        PlayerEvent::PlaybackRestart => {
            if state.seeking {
                state.seeking = false;
                let _ = events.send(PlaybackEvent::Seeked {
                    position: state.position,
                });
                reporter.progress(ProgressEvent::TimeUpdate, events).await;
            }
        }
        PlayerEvent::EndFile { reason, error } => state.end = Some((reason, error)),
        PlayerEvent::Shutdown => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::models::UserItemData;

    #[test]
    fn titles() {
        let mut item = BaseItem {
            id: "1".into(),
            name: "Pilot".into(),
            series_name: Some("Show".into()),
            parent_index_number: Some(1),
            index_number: Some(2),
            ..Default::default()
        };
        assert_eq!(display_title(&item), "Show - S01E02 - Pilot");
        item.index_number = None;
        assert_eq!(display_title(&item), "Show - Pilot");
        let movie = BaseItem {
            id: "2".into(),
            name: "Film".into(),
            item_type: Some("Movie".into()),
            production_year: Some(1999),
            ..Default::default()
        };
        assert_eq!(display_title(&movie), "Film (1999)");
    }

    #[test]
    fn request_from_item_resumes() {
        let item = BaseItem {
            id: "abc".into(),
            name: "Song".into(),
            media_type: Some("Audio".into()),
            user_data: Some(UserItemData {
                playback_position_ticks: 300_000_000,
                ..Default::default()
            }),
            ..Default::default()
        };
        let r = PlayRequest::from_item("u", &item);
        assert_eq!(r.item_id, "abc");
        assert_eq!(r.resume_ticks, Some(300_000_000));
        assert_eq!(r.media_type.as_deref(), Some("Audio"));
        assert_eq!(r.max_streaming_bitrate, DEFAULT_MAX_STREAMING_BITRATE);
        let fresh = BaseItem {
            user_data: Some(UserItemData::default()),
            ..item
        };
        assert_eq!(PlayRequest::from_item("u", &fresh).resume_ticks, None);
    }

    // --- End-to-end with a fake Jellyfin server and the real mpv -------------

    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    type Log = Arc<Mutex<Vec<(String, String, serde_json::Value)>>>;

    /// A WAV file of silence.
    fn silent_wav(seconds: u32) -> Vec<u8> {
        let rate = 8000u32;
        let data_len = rate * 2 * seconds;
        let mut wav = Vec::with_capacity(44 + data_len as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&1u16.to_le_bytes()); // mono
        wav.extend_from_slice(&rate.to_le_bytes());
        wav.extend_from_slice(&(rate * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.resize(44 + data_len as usize, 0);
        wav
    }

    /// Minimal HTTP/1.1 server answering PlaybackInfo, the stream and reports.
    async fn fake_server(seconds: u32) -> (String, Log) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let log: Log = Arc::default();
        let wav = Arc::new(silent_wav(seconds));
        let server_log = log.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut conn, _)) = listener.accept().await else {
                    return;
                };
                let log = server_log.clone();
                let wav = wav.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let header_end = loop {
                        let n = conn.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break i + 4;
                        }
                    };
                    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
                    let mut first = head.lines().next().unwrap_or("").split(' ');
                    let method = first.next().unwrap_or("").to_string();
                    let target = first.next().unwrap_or("").to_string();
                    let length: usize = head
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse().ok())?
                        })
                        .unwrap_or(0);
                    while buf.len() < header_end + length {
                        let n = conn.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    let body = serde_json::from_slice(&buf[header_end..]).unwrap_or_default();
                    let path = target.split('?').next().unwrap_or("").to_string();
                    log.lock().unwrap().push((method, target, body));
                    let mut extra_headers = String::new();
                    let (status, ctype, payload): (&str, &str, Vec<u8>) =
                        if path.ends_with("/PlaybackInfo") {
                            let info = serde_json::json!({
                                "MediaSources": [{
                                    "Id": "src1", "Container": "wav",
                                    "SupportsDirectPlay": true, "SupportsDirectStream": true,
                                    "RunTimeTicks": seconds as i64 * 10_000_000,
                                    "MediaStreams": []
                                }],
                                "PlaySessionId": "ps1"
                            });
                            ("200 OK", "application/json", info.to_string().into_bytes())
                        } else if path.ends_with("/stream") {
                            // Honour `Range: bytes=N-` so mpv can seek (--start).
                            let from = head.lines().find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                if !k.eq_ignore_ascii_case("range") {
                                    return None;
                                }
                                v.trim()
                                    .strip_prefix("bytes=")?
                                    .split('-')
                                    .next()?
                                    .parse::<usize>()
                                    .ok()
                            });
                            match from {
                                Some(from) if from > 0 && from < wav.len() => {
                                    extra_headers = format!(
                                        "Content-Range: bytes {from}-{}/{}\r\n",
                                        wav.len() - 1,
                                        wav.len()
                                    );
                                    ("206 Partial Content", "audio/wav", wav[from..].to_vec())
                                }
                                _ => ("200 OK", "audio/wav", wav.to_vec()),
                            }
                        } else {
                            ("204 No Content", "text/plain", Vec::new())
                        };
                    let response = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\n{extra_headers}Connection: close\r\n\r\n",
                        payload.len()
                    );
                    let _ = conn.write_all(response.as_bytes()).await;
                    let _ = conn.write_all(&payload).await;
                    let _ = conn.shutdown().await;
                });
            }
        });
        (base, log)
    }

    fn test_options() -> PlayerOptions {
        PlayerOptions {
            extra_args: vec![
                "--no-config".into(),
                "--no-video".into(),
                "--ao=null".into(),
            ],
            ..Default::default()
        }
    }

    fn audio_request() -> PlayRequest {
        PlayRequest {
            title: "Silence".into(),
            media_type: Some("Audio".into()),
            ..PlayRequest::new("u1", "item1")
        }
    }

    fn reports(log: &Log) -> Vec<(String, serde_json::Value)> {
        log.lock()
            .unwrap()
            .iter()
            .filter(|(_, t, _)| t.starts_with("/Sessions/"))
            .map(|(_, t, b)| (t.clone(), b.clone()))
            .collect()
    }

    #[tokio::test]
    #[ignore = "needs mpv installed"]
    async fn plays_to_the_end_and_reports() {
        let (base, log) = fake_server(2).await;
        let client = Client::new(&base, "dev").unwrap().with_token("tok3n");
        let mut handle = spawn_playback(client, audio_request(), test_options());
        let mut seen = Vec::new();
        while let Some(event) = handle.events.recv().await {
            seen.push(event);
        }
        let outcome = handle.task.await.unwrap().unwrap();
        assert!(outcome.reached_end, "{outcome:?} {seen:?}");
        assert!(outcome.stopped_reported);
        assert_eq!(outcome.method, PlayMethod::DirectPlay);
        assert_eq!(outcome.position_ticks, 20_000_000);
        assert!(matches!(seen.last(), Some(PlaybackEvent::Finished(_))));
        assert!(!format!("{seen:?}").contains("tok3n"));

        let reports = reports(&log);
        assert_eq!(reports.first().unwrap().0, "/Sessions/Playing");
        let (path, stopped) = reports.last().unwrap();
        assert_eq!(path, "/Sessions/Playing/Stopped");
        assert_eq!(stopped["ItemId"], "item1");
        assert_eq!(stopped["MediaSourceId"], "src1");
        assert_eq!(stopped["PlaySessionId"], "ps1");
        assert_eq!(stopped["PositionTicks"], 20_000_000);
        let requests = log.lock().unwrap().clone();
        assert!(
            requests
                .iter()
                .any(|(_, t, _)| t.starts_with("/Audio/item1/stream?"))
        );
    }

    #[tokio::test]
    #[ignore = "needs mpv installed"]
    async fn pause_and_stop_are_reported() {
        let (base, log) = fake_server(120).await;
        let client = Client::new(&base, "dev").unwrap().with_token("tok3n");
        let request = PlayRequest {
            resume_ticks: Some(30 * 10_000_000),
            ..audio_request()
        };
        let mut handle = spawn_playback(client, request, test_options());
        let wait_for = async |handle: &mut PlaybackHandle, want: fn(&PlaybackEvent) -> bool| {
            let deadline = Duration::from_secs(10);
            loop {
                let event = tokio::time::timeout(deadline, handle.events.recv())
                    .await
                    .expect("timed out waiting for a playback event")
                    .expect("playback ended early");
                if want(&event) {
                    return event;
                }
            }
        };
        wait_for(&mut handle, |e| matches!(e, PlaybackEvent::Started { .. })).await;
        assert!(handle.send(PlayerControl::SetPause(true)));
        wait_for(&mut handle, |e| *e == PlaybackEvent::Paused(true)).await;
        assert!(handle.stop());
        let outcome = handle.task.await.unwrap().unwrap();
        assert!(!outcome.reached_end);
        assert!(outcome.error.is_none());
        let position = ticks_to_seconds(outcome.position_ticks);
        assert!((29.0..40.0).contains(&position), "{position}");

        let reports = reports(&log);
        let pause = reports
            .iter()
            .find(|(p, b)| p == "/Sessions/Playing/Progress" && b["EventName"] == "Pause")
            .expect("pause reported");
        assert_eq!(pause.1["IsPaused"], true);
        assert_eq!(pause.1["PlayMethod"], "DirectPlay");
        let (path, stopped) = reports.last().unwrap();
        assert_eq!(path, "/Sessions/Playing/Stopped");
        assert_eq!(stopped["PositionTicks"], outcome.position_ticks);
        // PlaybackInfo asked to start at the resume position.
        let requests = log.lock().unwrap().clone();
        let info = requests
            .iter()
            .find(|(_, t, _)| t.contains("/PlaybackInfo"))
            .unwrap();
        assert_eq!(info.2["StartTimeTicks"], 300_000_000);
    }
}
