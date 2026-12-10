//! A playback session: PlaybackInfo → mpv → progress reports → Stopped.
//!
//! UI-agnostic: status goes out on a channel of [`PlaybackEvent`]s and the
//! player is driven with [`PlayerControl`]s. The TUI runs it in a background
//! task via [`spawn_playback`].

use super::ipc::{EndReason, MpvCommand, MpvIpc, PlayerEvent, SeekMode};
use super::mpv::{LaunchSpec, MpvProcess, PlayerOptions};
use super::tracks::plan_tracks;
use crate::api::Client;
use crate::api::models::BaseItem;
use crate::api::playback::{
    DEFAULT_MAX_STREAMING_BITRATE, PlayMethod, PlaybackInfoOptions, PlaybackReport, ProgressEvent,
    SelectedStream, StreamUrl, seconds_to_ticks, ticks_to_seconds,
};
use anyhow::Result;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// How often progress is reported while playing.
pub const PROGRESS_INTERVAL: Duration = Duration::from_secs(10);

/// What to play.
#[derive(Debug, Clone, PartialEq)]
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
    /// Jellyfin audio stream index (`MediaStream.Index`); `None`: server/mpv default.
    pub audio_stream_index: Option<i32>,
    /// Jellyfin subtitle stream index; `-1` turns subtitles off; `None`: default.
    pub subtitle_stream_index: Option<i32>,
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
            audio_stream_index: None,
            subtitle_stream_index: None,
        }
    }

    /// Play these streams (from the track picker). `media_source_id` should be
    /// the source the indexes belong to (`TrackChoices::media_source_id`).
    pub fn with_tracks(
        mut self,
        media_source_id: Option<String>,
        audio: Option<i32>,
        subtitle: Option<i32>,
    ) -> Self {
        if media_source_id.is_some() {
            self.media_source_id = media_source_id;
        }
        self.audio_stream_index = audio;
        self.subtitle_stream_index = subtitle;
        self
    }

    /// Ask the server for at most this many bits/s (`Config::max_streaming_bitrate`).
    pub fn with_max_bitrate(mut self, bits_per_second: u64) -> Self {
        self.max_streaming_bitrate = bits_per_second;
        self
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
    /// A source was chosen and mpv is being launched; also sent right after
    /// [`PlaybackEvent::Advanced`] for the item that plays now.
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
    /// mpv moved on to the preloaded item without stopping: `finished` is the
    /// item that ended (already reported Stopped), `next_item_id` plays now and
    /// gets its own `Starting` and `Started`.
    Advanced {
        finished: PlaybackOutcome,
        next_item_id: String,
    },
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
    /// Queue this item after the current one so mpv plays it without a gap
    /// (replacing any earlier preload); `None` removes the preload.
    Preload(Option<Box<PlayRequest>>),
    /// Move on to the preloaded item now (stops if there is none).
    SkipToNext,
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
                // For transcodes the server builds these into the TranscodingUrl.
                audio_stream_index: request.audio_stream_index,
                subtitle_stream_index: request.subtitle_stream_index,
            },
        )
        .await?;
    let stream: SelectedStream =
        client.select_stream(&request.item_id, request.media_type.as_deref(), &info)?;
    let _ = events.send(PlaybackEvent::Starting {
        method: stream.method,
        media_source_id: stream.media_source_id.clone(),
    });

    let plan = info
        .media_sources
        .iter()
        .find(|s| s.id == stream.media_source_id)
        .map(|source| {
            plan_tracks(
                client,
                &request.item_id,
                source,
                stream.method,
                request.audio_stream_index,
                request.subtitle_stream_index,
            )
        })
        .unwrap_or_default();
    for warning in &plan.warnings {
        let _ = events.send(PlaybackEvent::Warning(warning.clone()));
    }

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
        aid: plan.aid,
        sid: plan.sid,
    };
    let (mut process, ipc, mut player_events) = MpvProcess::launch(options, &spec).await?;
    reporter.stopped = false;

    let mut session = Session {
        client,
        ipc: &ipc,
        events,
        state: PlayerState {
            position: resume_ticks.map(ticks_to_seconds).unwrap_or(0.0),
            ..Default::default()
        },
        reporter,
        current: Entry::new(&request.item_id, &stream),
        next: None,
        pending_subtitle: plan.external_subtitle,
    };
    let exited = async {
        let _ = process.child.wait().await;
    };
    let result = session
        .run(&stream.url, &mut player_events, &mut controls, exited)
        .await;
    if let Err(e) = result {
        let _ = ipc.quit().await;
        process.finish(Duration::from_secs(2)).await;
        return Err(e);
    }
    process.finish(Duration::from_secs(3)).await;
    // Also reports Stopped when mpv never opened the file, to close the play session.
    Ok(session.finish_current().await)
}

/// The item behind one mpv playlist entry.
#[derive(Debug, Clone)]
struct Entry {
    item_id: String,
    media_source_id: String,
    method: PlayMethod,
    run_time_ticks: Option<i64>,
    /// mpv's `playlist_entry_id`, once known.
    entry_id: Option<i64>,
}

impl Entry {
    fn new(item_id: &str, stream: &SelectedStream) -> Self {
        Self {
            item_id: item_id.to_string(),
            media_source_id: stream.media_source_id.clone(),
            method: stream.method,
            run_time_ticks: stream.run_time_ticks,
            entry_id: None,
        }
    }
}

/// An item appended to mpv's playlist, with its own play session on the server.
struct Prepared {
    entry: Entry,
    /// Not started yet (`stopped: true`, so dropping it reports nothing).
    reporter: Reporter,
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
        // handled by the session, which owns the playlist
        PlayerControl::Preload(_) | PlayerControl::SkipToNext => Ok(()),
    }
}

/// A running mpv: loads the file, follows its events and applies controls.
struct Session<'a> {
    client: &'a Client,
    ipc: &'a MpvIpc,
    events: &'a mpsc::UnboundedSender<PlaybackEvent>,
    state: PlayerState,
    /// Reports for the item playing now (`current`).
    reporter: Reporter,
    current: Entry,
    /// The item mpv plays after `current`, if one was preloaded.
    next: Option<Prepared>,
    /// External subtitle to add once the file is loaded (contains the token).
    pending_subtitle: Option<StreamUrl>,
}

impl Session<'_> {
    /// Open `url`, then run until mpv closes the connection or `exited`
    /// completes. Errors only if mpv refuses to open the stream.
    async fn run(
        &mut self,
        url: &StreamUrl,
        player_events: &mut mpsc::UnboundedReceiver<PlayerEvent>,
        controls: &mut mpsc::UnboundedReceiver<PlayerControl>,
        exited: impl Future<Output = ()>,
    ) -> Result<()> {
        if let Err(e) = self.ipc.observe_defaults().await {
            self.warn(format!("could not observe mpv properties: {e:#}"));
        }
        // Only now open the file, so no event from the start of playback is missed.
        self.current.entry_id = self
            .ipc
            .load_file(url.expose())
            .await
            .map_err(|e| e.context("mpv could not open the stream"))?;

        let mut ticker = tokio::time::interval_at(
            tokio::time::Instant::now() + PROGRESS_INTERVAL,
            PROGRESS_INTERVAL,
        );
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut controls_open = true;
        tokio::pin!(exited);

        loop {
            tokio::select! {
                event = player_events.recv() => {
                    let Some(event) = event else { break };
                    self.handle_player_event(event).await;
                }
                control = controls.recv(), if controls_open => match control {
                    Some(control) => {
                        if let Err(e) = self.control(control).await {
                            self.warn(format!("{e:#}"));
                        }
                    }
                    // The UI dropped its handle: keep playing until mpv exits.
                    None => controls_open = false,
                },
                _ = ticker.tick() => {
                    self.reporter.progress(ProgressEvent::TimeUpdate, self.events).await;
                }
                _ = &mut exited => {
                    // Drain what mpv wrote before exiting, then stop.
                    while let Ok(Some(event)) =
                        tokio::time::timeout(Duration::from_millis(500), player_events.recv()).await
                    {
                        self.handle_player_event(event).await;
                    }
                    break;
                }
            }
        }
        Ok(())
    }

    async fn control(&mut self, control: PlayerControl) -> Result<()> {
        match control {
            PlayerControl::Preload(request) => self.preload(request.map(|r| *r)).await,
            PlayerControl::SkipToNext => {
                if self
                    .next
                    .as_ref()
                    .is_some_and(|n| n.entry.entry_id.is_some())
                {
                    self.ipc.request(MpvCommand::PlaylistNext).await.map(drop)
                } else {
                    self.ipc.quit().await
                }
            }
            other => apply_control(self.ipc, other).await,
        }
    }

    /// Replace what plays after the current item.
    async fn preload(&mut self, request: Option<PlayRequest>) -> Result<()> {
        if let Some(old) = self.next.take()
            && old.entry.entry_id.is_some()
        {
            self.ipc.request(MpvCommand::PlaylistClear).await?;
        }
        let Some(request) = request else {
            return Ok(());
        };
        let info = self
            .client
            .playback_info(
                &request.user_id,
                &request.item_id,
                &PlaybackInfoOptions {
                    max_streaming_bitrate: request.max_streaming_bitrate,
                    start_time_ticks: None,
                    media_source_id: request.media_source_id.clone(),
                    audio_stream_index: None,
                    subtitle_stream_index: None,
                },
            )
            .await?;
        let stream =
            self.client
                .select_stream(&request.item_id, request.media_type.as_deref(), &info)?;
        let mut entry = Entry::new(&request.item_id, &stream);
        entry.entry_id = self.ipc.append_file(stream.url.expose()).await?;
        if entry.entry_id.is_none() {
            // mpv older than 0.38: cannot tell entries apart, so don't preload
            self.ipc.request(MpvCommand::PlaylistClear).await?;
            return Ok(());
        }
        self.next = Some(Prepared {
            entry,
            reporter: Reporter {
                client: self.client.clone(),
                report: PlaybackReport::new(&stream, &request.item_id),
                started: false,
                stopped: true,
            },
        });
        Ok(())
    }

    /// Report the current item as stopped and describe how it ended.
    async fn finish_current(&mut self) -> PlaybackOutcome {
        let state = &self.state;
        let runtime_ticks = self
            .current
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
        let reporter = &mut self.reporter;
        if reached_end && let Some(runtime) = runtime_ticks {
            // time-pos stops slightly before the end; make sure the server sees it watched.
            reporter.report.position_ticks = reporter.report.position_ticks.max(runtime);
        }
        reporter.report.failed = error.is_some();
        let stopped_reported = reporter.stop(self.events).await;
        PlaybackOutcome {
            item_id: self.current.item_id.clone(),
            position_ticks: reporter.report.position_ticks,
            runtime_ticks,
            reached_end,
            method: self.current.method,
            error,
            stopped_reported,
        }
    }

    /// mpv started the preloaded entry: close the previous item, switch over.
    async fn advance(&mut self, next: Prepared) {
        let finished = self.finish_current().await;
        let paused = self.state.paused;
        self.current = next.entry;
        self.reporter = next.reporter;
        self.reporter.stopped = false;
        self.reporter.report.is_paused = paused;
        self.state = PlayerState {
            paused,
            ..Default::default()
        };
        let _ = self.events.send(PlaybackEvent::Advanced {
            finished,
            next_item_id: self.current.item_id.clone(),
        });
        // how the new item streams (it may transcode where the last did not)
        let _ = self.events.send(PlaybackEvent::Starting {
            method: self.current.method,
            media_source_id: self.current.media_source_id.clone(),
        });
    }

    fn warn(&self, message: String) {
        let _ = self.events.send(PlaybackEvent::Warning(message));
    }

    async fn mark_started(&mut self) {
        if !self.reporter.started {
            self.reporter.start(self.events).await;
            let _ = self.events.send(PlaybackEvent::Started {
                duration: self.state.duration,
            });
        }
    }

    /// `sub-add` needs a loaded file: called on `file-loaded` (or the first
    /// `playback-restart`), at most once.
    async fn add_pending_subtitle(&mut self) {
        if let Some(url) = self.pending_subtitle.take()
            && let Err(e) = self.ipc.sub_add(url.expose()).await
        {
            // The error names the command only, never the URL.
            self.warn(format!("could not load the external subtitle: {e:#}"));
        }
    }

    async fn handle_player_event(&mut self, event: PlayerEvent) {
        let state = &mut self.state;
        match event {
            PlayerEvent::TimePos(Some(pos)) => {
                // mpv may load the file before our IPC connection exists, so the
                // first position (sent right after observe_property) also counts.
                self.mark_started().await;
                let state = &mut self.state;
                state.position = pos;
                self.reporter.report.position_ticks = seconds_to_ticks(pos);
                let second = pos.floor() as i64;
                if state.last_emitted_second != Some(second) {
                    state.last_emitted_second = Some(second);
                    let _ = self.events.send(PlaybackEvent::Position {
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
                self.reporter.report.is_paused = paused;
                if changed {
                    let _ = self.events.send(PlaybackEvent::Paused(paused));
                    let name = if paused {
                        ProgressEvent::Pause
                    } else {
                        ProgressEvent::Unpause
                    };
                    self.reporter.progress(name, self.events).await;
                }
            }
            PlayerEvent::FileLoaded => {
                self.add_pending_subtitle().await;
                self.mark_started().await;
            }
            PlayerEvent::Seek => state.seeking = true,
            PlayerEvent::PlaybackRestart => {
                self.add_pending_subtitle().await;
                let state = &mut self.state;
                if state.seeking {
                    state.seeking = false;
                    let _ = self.events.send(PlaybackEvent::Seeked {
                        position: state.position,
                    });
                    self.reporter
                        .progress(ProgressEvent::TimeUpdate, self.events)
                        .await;
                }
            }
            PlayerEvent::StartFile { entry_id } => {
                let is_next = entry_id.is_some()
                    && self
                        .next
                        .as_ref()
                        .is_some_and(|n| n.entry.entry_id == entry_id);
                if is_next && let Some(next) = self.next.take() {
                    self.advance(next).await;
                } else if self.current.entry_id.is_none() {
                    self.current.entry_id = entry_id;
                }
            }
            PlayerEvent::EndFile {
                reason,
                error,
                entry_id,
            } => {
                // ignore entries that are not the current one (none should end)
                if entry_id.is_none() || entry_id == self.current.entry_id {
                    state.end = Some((reason, error));
                }
            }
            PlayerEvent::Shutdown => {}
        }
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

    #[test]
    fn request_with_tracks() {
        let r = PlayRequest::new("u", "i").with_tracks(Some("src9".into()), Some(2), Some(-1));
        assert_eq!(r.media_source_id.as_deref(), Some("src9"));
        assert_eq!(r.audio_stream_index, Some(2));
        assert_eq!(r.subtitle_stream_index, Some(-1));
        let r = PlayRequest::new("u", "i").with_tracks(None, None, Some(4));
        assert_eq!(r.media_source_id, None);
        assert_eq!(r.subtitle_stream_index, Some(4));
    }

    /// `max_bitrate` from the config reaches the server, which decides on
    /// direct play vs transcoding from it.
    #[tokio::test]
    async fn configured_max_bitrate_reaches_playback_info() {
        use crate::api::test_server::{Route, TestServer};
        let config: crate::config::Config =
            toml::from_str("device_id = \"d1\"\nmax_bitrate = \"8 Mbps\"").unwrap();
        // no sources: playback stops after PlaybackInfo, before mpv
        let server = TestServer::start(vec![Route::json(
            "POST",
            "/Items/item1/PlaybackInfo",
            r#"{"MediaSources": [], "PlaySessionId": "ps1"}"#,
        )])
        .await;
        let client = Client::new(&server.url(), "dev").unwrap().with_token("tok");
        let request =
            PlayRequest::new("u1", "item1").with_max_bitrate(config.max_streaming_bitrate());
        let (events, _rx) = mpsc::unbounded_channel();
        let (_controls, control_rx) = mpsc::unbounded_channel();
        let result = run_playback(
            &client,
            &request,
            &PlayerOptions::default(),
            &events,
            control_rx,
        )
        .await;
        assert!(result.is_err(), "nothing to play");
        let body = server.single_request().body_json();
        assert_eq!(body["MaxStreamingBitrate"], 8_000_000);
        assert_eq!(body["DeviceProfile"]["MaxStreamingBitrate"], 8_000_000);
        assert_eq!(body["DeviceProfile"]["MaxStaticBitrate"], 8_000_000);
    }

    /// A fake mpv over a Unix socket: answers every command, reports
    /// `file-loaded` a little after `loadfile`, and ends playback once it got
    /// `sub-add`. The external subtitle must only be sent after the load.
    #[tokio::test]
    async fn sub_add_is_sent_only_after_the_file_is_loaded() {
        use serde_json::{Value, json};
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use tokio::net::UnixListener;

        const TOKEN: &str = "sess-s3cret";
        let dir = super::super::mpv::test_dir("session-subadd");
        let socket = dir.join("mpv.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let fake = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, write) = stream.into_split();
            let write = Arc::new(tokio::sync::Mutex::new(write));
            let loaded = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let mut lines = BufReader::new(read).lines();
            // (command, whether file-loaded had been sent when it arrived)
            let mut received: Vec<(Value, bool)> = Vec::new();
            while let Some(line) = lines.next_line().await.unwrap() {
                let v: Value = serde_json::from_str(&line).unwrap();
                let cmd = v["command"].clone();
                received.push((
                    cmd.clone(),
                    loaded.load(std::sync::atomic::Ordering::SeqCst),
                ));
                let reply =
                    json!({"request_id": v["request_id"], "error": "success", "data": null});
                write
                    .lock()
                    .await
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
                if cmd[0] == "loadfile" {
                    let (write, loaded) = (write.clone(), loaded.clone());
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(150)).await;
                        loaded.store(true, std::sync::atomic::Ordering::SeqCst);
                        write
                            .lock()
                            .await
                            .write_all(
                                b"{\"event\":\"file-loaded\"}\n{\"event\":\"playback-restart\"}\n",
                            )
                            .await
                            .unwrap();
                    });
                }
                if cmd[0] == "sub-add" {
                    write
                        .lock()
                        .await
                        .write_all(b"{\"event\":\"end-file\",\"reason\":\"eof\"}\n{\"event\":\"shutdown\"}\n")
                        .await
                        .unwrap();
                    break;
                }
            }
            received
        });

        // Nothing listens on port 9 locally: reports fail fast as warnings.
        let client = Client::new("http://127.0.0.1:9", "dev")
            .unwrap()
            .with_token(TOKEN);
        let stream_url = client
            .direct_stream_url("item1", false, "src1", None)
            .unwrap();
        let subtitle = client.subtitle_url("item1", "src1", 6, "srt").unwrap();
        let (ipc, mut player_events) = MpvIpc::connect(&socket, Duration::from_secs(2))
            .await
            .unwrap();
        let (events_tx, mut events_rx) = mpsc::unbounded_channel();
        let (_controls_tx, mut controls) = mpsc::unbounded_channel();
        let mut session = Session {
            client: &client,
            ipc: &ipc,
            events: &events_tx,
            state: PlayerState::default(),
            current: Entry {
                item_id: "item1".into(),
                media_source_id: "src1".into(),
                method: PlayMethod::DirectPlay,
                run_time_ticks: None,
                entry_id: None,
            },
            next: None,
            reporter: Reporter {
                client: client.clone(),
                report: PlaybackReport {
                    item_id: "item1".into(),
                    media_source_id: "src1".into(),
                    play_session_id: None,
                    position_ticks: 0,
                    is_paused: false,
                    is_muted: false,
                    can_seek: true,
                    play_method: PlayMethod::DirectPlay,
                    event_name: None,
                    failed: false,
                },
                started: false,
                stopped: true, // no Stopped report from Drop in this test
            },
            pending_subtitle: Some(subtitle),
        };
        tokio::time::timeout(
            Duration::from_secs(10),
            session.run(
                &stream_url,
                &mut player_events,
                &mut controls,
                std::future::pending(),
            ),
        )
        .await
        .expect("session did not end")
        .unwrap();
        assert!(session.pending_subtitle.is_none());
        assert_eq!(
            session.state.end,
            Some((EndReason::Eof, None)),
            "end-file seen"
        );

        let received = fake.await.unwrap();
        let names: Vec<&str> = received
            .iter()
            .map(|(c, _)| c[0].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "observe_property",
                "observe_property",
                "observe_property",
                "loadfile",
                "sub-add"
            ]
        );
        let (sub_add, after_load) = received.last().unwrap();
        assert!(after_load, "sub-add was sent before file-loaded");
        let url = sub_add[1].as_str().unwrap();
        assert!(url.ends_with(&format!(
            "/Videos/item1/src1/Subtitles/6/0/Stream.srt?api_key={TOKEN}"
        )));
        assert_eq!(sub_add[2], "select");

        drop(session);
        drop(events_tx);
        let mut seen = Vec::new();
        while let Some(e) = events_rx.recv().await {
            seen.push(e);
        }
        assert!(
            seen.iter()
                .any(|e| matches!(e, PlaybackEvent::Started { .. }))
        );
        assert!(!format!("{seen:?}").contains(TOKEN));
        let _ = std::fs::remove_dir_all(dir);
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

    fn second_track() -> Option<Box<PlayRequest>> {
        Some(Box::new(PlayRequest {
            title: "More silence".into(),
            media_type: Some("Audio".into()),
            ..PlayRequest::new("u1", "item2")
        }))
    }

    /// (path, ItemId) of the Playing / Stopped reports, in order.
    fn starts_and_stops(log: &Log) -> Vec<(String, String)> {
        reports(log)
            .into_iter()
            .filter(|(p, _)| p == "/Sessions/Playing" || p == "/Sessions/Playing/Stopped")
            .map(|(p, b)| (p, b["ItemId"].as_str().unwrap_or("").to_string()))
            .collect()
    }

    #[tokio::test]
    #[ignore = "needs mpv installed"]
    async fn moves_on_to_the_preloaded_item_in_the_same_mpv() {
        let (base, log) = fake_server(2).await;
        let client = Client::new(&base, "dev").unwrap().with_token("tok3n");
        let mut handle = spawn_playback(client, audio_request(), test_options());
        assert!(handle.send(PlayerControl::Preload(second_track())));
        let mut seen = Vec::new();
        while let Some(event) = handle.events.recv().await {
            seen.push(event);
        }
        let outcome = handle.task.await.unwrap().unwrap();
        assert_eq!(outcome.item_id, "item2");
        assert!(outcome.reached_end, "{outcome:?}");

        let advanced: Vec<_> = seen
            .iter()
            .filter_map(|e| match e {
                PlaybackEvent::Advanced {
                    finished,
                    next_item_id,
                } => Some((finished.clone(), next_item_id.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(advanced.len(), 1, "{seen:?}");
        let (finished, next) = &advanced[0];
        assert_eq!(finished.item_id, "item1");
        assert!(finished.reached_end && finished.stopped_reported);
        assert_eq!(finished.position_ticks, 20_000_000);
        assert_eq!(next, "item2");
        let started = seen
            .iter()
            .filter(|e| matches!(e, PlaybackEvent::Started { .. }))
            .count();
        assert_eq!(started, 2, "one Started per item");
        let starting = seen
            .iter()
            .filter(|e| matches!(e, PlaybackEvent::Starting { .. }))
            .count();
        assert_eq!(starting, 2, "one Starting per item (the method may differ)");
        assert!(!format!("{seen:?}").contains("tok3n"));

        assert_eq!(
            starts_and_stops(&log),
            [
                ("/Sessions/Playing".to_string(), "item1".to_string()),
                ("/Sessions/Playing/Stopped".into(), "item1".into()),
                ("/Sessions/Playing".into(), "item2".into()),
                ("/Sessions/Playing/Stopped".into(), "item2".into()),
            ]
        );
    }

    #[tokio::test]
    #[ignore = "needs mpv installed"]
    async fn skip_to_the_preloaded_item_starts_it_from_the_beginning() {
        let (base, log) = fake_server(120).await;
        let client = Client::new(&base, "dev").unwrap().with_token("tok3n");
        let request = PlayRequest {
            resume_ticks: Some(30 * 10_000_000),
            ..audio_request()
        };
        let mut handle = spawn_playback(client, request, test_options());
        let next = async |handle: &mut PlaybackHandle| {
            tokio::time::timeout(Duration::from_secs(10), handle.events.recv())
                .await
                .expect("timed out waiting for a playback event")
                .expect("playback ended early")
        };
        loop {
            if matches!(next(&mut handle).await, PlaybackEvent::Started { .. }) {
                break;
            }
        }
        assert!(handle.send(PlayerControl::Preload(second_track())));
        // let the preload land, then skip
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(handle.send(PlayerControl::SkipToNext));
        let finished = loop {
            if let PlaybackEvent::Advanced { finished, .. } = next(&mut handle).await {
                break finished;
            }
        };
        assert_eq!(finished.item_id, "item1");
        assert!(!finished.reached_end);
        let at = ticks_to_seconds(finished.position_ticks);
        assert!((29.0..40.0).contains(&at), "{at}");
        // the launch's --start=30 must not apply to the second item
        let position = loop {
            if let PlaybackEvent::Position { position, .. } = next(&mut handle).await {
                break position;
            }
        };
        assert!(position < 5.0, "second item started at {position}");

        assert!(handle.stop());
        let outcome = handle.task.await.unwrap().unwrap();
        assert_eq!(outcome.item_id, "item2");
        assert!(!outcome.reached_end);
        assert_eq!(
            starts_and_stops(&log),
            [
                ("/Sessions/Playing".to_string(), "item1".to_string()),
                ("/Sessions/Playing/Stopped".into(), "item1".into()),
                ("/Sessions/Playing".into(), "item2".into()),
                ("/Sessions/Playing/Stopped".into(), "item2".into()),
            ]
        );
    }
}
