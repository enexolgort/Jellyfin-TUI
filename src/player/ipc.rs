//! mpv JSON IPC: newline-delimited JSON over a Unix socket.
//!
//! See <https://mpv.io/manual/stable/#json-ipc>. Commands are sent as
//! `{"command": [...], "request_id": N}`; mpv answers with
//! `{"request_id": N, "error": "success", "data": ...}` and emits
//! `{"event": "..."}` messages at any time.

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::OwnedWriteHalf;
use tokio::sync::{Mutex, mpsc, oneshot};

/// Property observer ids used with `observe_property`.
pub const OBSERVE_TIME_POS: u64 = 1;
pub const OBSERVE_PAUSE: u64 = 2;
pub const OBSERVE_DURATION: u64 = 3;

/// How long to wait for mpv to answer a command.
const REPLY_TIMEOUT: Duration = Duration::from_secs(5);

/// Why mpv stopped playing a file (`end-file` event `reason`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndReason {
    /// Reached the end of the file.
    Eof,
    /// Stopped by a command (e.g. playlist navigation).
    Stop,
    /// The user quit mpv.
    Quit,
    /// Playback failed; see `error`.
    Error,
    Redirect,
    Unknown(String),
}

impl EndReason {
    fn parse(reason: &str) -> Self {
        match reason {
            "eof" => EndReason::Eof,
            "stop" => EndReason::Stop,
            "quit" => EndReason::Quit,
            "error" => EndReason::Error,
            "redirect" => EndReason::Redirect,
            other => EndReason::Unknown(other.to_string()),
        }
    }
}

/// An asynchronous event from mpv.
#[derive(Debug, Clone, PartialEq)]
pub enum PlayerEvent {
    /// `time-pos` changed (seconds); `None` while unavailable.
    TimePos(Option<f64>),
    /// `pause` changed.
    Pause(bool),
    /// `duration` changed (seconds); `None` while unknown.
    Duration(Option<f64>),
    /// mpv starts a playlist entry (before loading it).
    StartFile { entry_id: Option<i64> },
    /// The file was opened and playback is about to start.
    FileLoaded,
    /// A seek started.
    Seek,
    /// Playback (re)started after loading or seeking.
    PlaybackRestart,
    /// The file ended.
    EndFile {
        reason: EndReason,
        error: Option<String>,
        /// The playlist entry that ended.
        entry_id: Option<i64>,
    },
    /// mpv is exiting.
    Shutdown,
}

/// One line received from mpv.
#[derive(Debug, Clone, PartialEq)]
pub enum IpcMessage {
    Event(PlayerEvent),
    Reply {
        request_id: u64,
        result: std::result::Result<Value, String>,
    },
    /// Valid JSON that we do not care about (other events, unrequested replies).
    Ignored,
}

/// Parse one line of mpv output. Errors only on invalid JSON.
pub fn parse_message(line: &str) -> Result<IpcMessage> {
    let value: Value = serde_json::from_str(line).context("invalid JSON from mpv")?;
    if let Some(event) = value.get("event").and_then(Value::as_str) {
        return Ok(parse_event(event, &value).map_or(IpcMessage::Ignored, IpcMessage::Event));
    }
    if let Some(request_id) = value.get("request_id").and_then(Value::as_u64) {
        let error = value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("success");
        let result = if error == "success" {
            Ok(value.get("data").cloned().unwrap_or(Value::Null))
        } else {
            Err(error.to_string())
        };
        return Ok(IpcMessage::Reply { request_id, result });
    }
    Ok(IpcMessage::Ignored)
}

fn parse_event(event: &str, value: &Value) -> Option<PlayerEvent> {
    let data = value.get("data");
    Some(match event {
        "property-change" => match value.get("name").and_then(Value::as_str)? {
            "time-pos" => PlayerEvent::TimePos(data.and_then(Value::as_f64)),
            "duration" => PlayerEvent::Duration(data.and_then(Value::as_f64)),
            "pause" => PlayerEvent::Pause(data.and_then(Value::as_bool)?),
            _ => return None,
        },
        "start-file" => PlayerEvent::StartFile {
            entry_id: value.get("playlist_entry_id").and_then(Value::as_i64),
        },
        "file-loaded" => PlayerEvent::FileLoaded,
        "seek" => PlayerEvent::Seek,
        "playback-restart" => PlayerEvent::PlaybackRestart,
        "end-file" => PlayerEvent::EndFile {
            reason: EndReason::parse(
                value
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown"),
            ),
            error: value
                .get("file_error")
                .and_then(Value::as_str)
                .map(str::to_string),
            entry_id: value.get("playlist_entry_id").and_then(Value::as_i64),
        },
        "shutdown" => PlayerEvent::Shutdown,
        _ => return None,
    })
}

/// How a seek target is interpreted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeekMode {
    Relative,
    Absolute,
}

/// A URL that contains the access token. `Debug` never shows it.
#[derive(Clone, PartialEq)]
pub struct SecretUrl(pub String);

impl std::fmt::Debug for SecretUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretUrl(<redacted>)")
    }
}

/// A command we send to mpv.
#[derive(Debug, Clone, PartialEq)]
pub enum MpvCommand {
    ObserveProperty {
        id: u64,
        name: &'static str,
    },
    /// Open a URL. Sent over the private socket instead of the command line,
    /// where other local users could read the token (`ps`, `/proc/*/cmdline`).
    LoadFile(SecretUrl),
    /// Add a URL to the end of the playlist; mpv moves on to it without a gap.
    AppendFile(SecretUrl),
    /// Remove every playlist entry except the one playing.
    PlaylistClear,
    /// Go to the next playlist entry now.
    PlaylistNext,
    /// Add an external subtitle file and select it (`sub-add <url> select`).
    /// Only valid once a file is loaded. The URL contains the token.
    SubAdd(SecretUrl),
    SetPause(bool),
    CyclePause,
    Seek {
        seconds: f64,
        mode: SeekMode,
    },
    Quit,
}

impl MpvCommand {
    /// The `command` array.
    pub fn args(&self) -> Value {
        match self {
            MpvCommand::ObserveProperty { id, name } => json!(["observe_property", id, name]),
            MpvCommand::LoadFile(url) => json!(["loadfile", url.0, "replace"]),
            // Per-file options (mpv 0.38+: flags, index, options): launch options such
            // as --start (resume) or --aid would otherwise apply to this file too.
            MpvCommand::AppendFile(url) => {
                json!(["loadfile", url.0, "append", -1, "start=0,aid=auto,sid=auto"])
            }
            MpvCommand::PlaylistClear => json!(["playlist-clear"]),
            MpvCommand::PlaylistNext => json!(["playlist-next"]),
            MpvCommand::SubAdd(url) => json!(["sub-add", url.0, "select"]),
            MpvCommand::SetPause(p) => json!(["set_property", "pause", p]),
            MpvCommand::CyclePause => json!(["cycle", "pause"]),
            MpvCommand::Seek { seconds, mode } => {
                let mode = match mode {
                    SeekMode::Relative => "relative",
                    SeekMode::Absolute => "absolute",
                };
                json!(["seek", seconds, mode])
            }
            MpvCommand::Quit => json!(["quit"]),
        }
    }

    /// One wire line, newline included.
    pub fn to_line(&self, request_id: u64) -> String {
        let mut line = json!({ "command": self.args(), "request_id": request_id }).to_string();
        line.push('\n');
        line
    }
}

/// `playlist_entry_id` from a `loadfile` reply.
fn entry_id(data: &Value) -> Option<i64> {
    data.get("playlist_entry_id").and_then(Value::as_i64)
}

type Pending = Arc<std::sync::Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

/// A connection to a running mpv. Cheap to clone.
#[derive(Clone)]
pub struct MpvIpc {
    writer: Arc<Mutex<OwnedWriteHalf>>,
    next_id: Arc<AtomicU64>,
    pending: Pending,
    closed: Arc<AtomicBool>,
}

impl MpvIpc {
    /// Connect to the socket, retrying until `timeout` while mpv starts up.
    /// Returns the connection and the stream of events; the stream ends when
    /// mpv closes the socket.
    pub async fn connect(
        socket: &Path,
        timeout: Duration,
    ) -> Result<(Self, mpsc::UnboundedReceiver<PlayerEvent>)> {
        let deadline = tokio::time::Instant::now() + timeout;
        let stream = loop {
            match UnixStream::connect(socket).await {
                Ok(s) => break s,
                Err(e) if tokio::time::Instant::now() >= deadline => {
                    return Err(anyhow!(e).context("mpv did not open its IPC socket in time"));
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        };
        Ok(Self::from_stream(stream))
    }

    /// Wrap an established connection (used by tests with a fake mpv).
    pub fn from_stream(stream: UnixStream) -> (Self, mpsc::UnboundedReceiver<PlayerEvent>) {
        let (read, write) = stream.into_split();
        let pending: Pending = Arc::default();
        let (tx, rx) = mpsc::unbounded_channel();
        let reader_pending = pending.clone();
        let closed = Arc::new(AtomicBool::new(false));
        let reader_closed = closed.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                match parse_message(&line) {
                    Ok(IpcMessage::Event(event)) => {
                        // The receiver may be gone; keep draining for replies.
                        let _ = tx.send(event);
                    }
                    Ok(IpcMessage::Reply { request_id, result }) => {
                        let waiter = reader_pending.lock().unwrap().remove(&request_id);
                        if let Some(waiter) = waiter {
                            let _ = waiter.send(result);
                        }
                    }
                    Ok(IpcMessage::Ignored) | Err(_) => {}
                }
            }
            // Socket closed: fail outstanding requests (dropping their senders).
            reader_closed.store(true, Ordering::SeqCst);
            reader_pending.lock().unwrap().clear();
        });
        let ipc = Self {
            writer: Arc::new(Mutex::new(write)),
            next_id: Arc::new(AtomicU64::new(1)),
            pending,
            closed,
        };
        (ipc, rx)
    }

    /// Whether mpv has closed the connection.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    async fn write(&self, command: &MpvCommand, request_id: u64) -> Result<()> {
        if self.is_closed() {
            bail!("mpv IPC connection lost");
        }
        let line = command.to_line(request_id);
        let mut writer = self.writer.lock().await;
        writer
            .write_all(line.as_bytes())
            .await
            .context("mpv IPC connection lost")?;
        writer.flush().await.context("mpv IPC connection lost")
    }

    /// Send a command and wait for mpv's reply.
    pub async fn request(&self, command: MpvCommand) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        if let Err(e) = self.write(&command, id).await {
            self.pending.lock().unwrap().remove(&id);
            return Err(e);
        }
        let reply = tokio::time::timeout(REPLY_TIMEOUT, rx).await;
        self.pending.lock().unwrap().remove(&id);
        match reply {
            Err(_) => bail!("mpv did not answer {:?} in time", command.args()[0]),
            Ok(Err(_)) => bail!("mpv closed the IPC connection"),
            Ok(Ok(Err(e))) => bail!("mpv rejected {}: {e}", command.args()[0]),
            Ok(Ok(Ok(data))) => Ok(data),
        }
    }

    /// Send a command without waiting for the reply (e.g. `quit`, after
    /// which mpv may close the socket before answering).
    pub async fn send(&self, command: MpvCommand) -> Result<()> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.write(&command, id).await
    }

    /// Observe `time-pos`, `pause` and `duration`.
    pub async fn observe_defaults(&self) -> Result<()> {
        for (id, name) in [
            (OBSERVE_TIME_POS, "time-pos"),
            (OBSERVE_PAUSE, "pause"),
            (OBSERVE_DURATION, "duration"),
        ] {
            self.request(MpvCommand::ObserveProperty { id, name })
                .await?;
        }
        Ok(())
    }

    /// Start playing `url` (secret: contains the token). Returns its playlist
    /// entry id (mpv 0.38+).
    pub async fn load_file(&self, url: &str) -> Result<Option<i64>> {
        self.request(MpvCommand::LoadFile(SecretUrl(url.to_string())))
            .await
            .map(|data| entry_id(&data))
    }

    /// Queue `url` after the current file (secret: contains the token).
    /// Returns its playlist entry id (mpv 0.38+).
    pub async fn append_file(&self, url: &str) -> Result<Option<i64>> {
        self.request(MpvCommand::AppendFile(SecretUrl(url.to_string())))
            .await
            .map(|data| entry_id(&data))
    }

    /// Add and select an external subtitle (secret: contains the token).
    /// Call after the file is loaded.
    pub async fn sub_add(&self, url: &str) -> Result<()> {
        self.request(MpvCommand::SubAdd(SecretUrl(url.to_string())))
            .await
            .map(drop)
    }

    pub async fn set_pause(&self, paused: bool) -> Result<()> {
        self.request(MpvCommand::SetPause(paused)).await.map(drop)
    }

    pub async fn seek(&self, seconds: f64, mode: SeekMode) -> Result<()> {
        self.request(MpvCommand::Seek { seconds, mode })
            .await
            .map(drop)
    }

    pub async fn quit(&self) -> Result<()> {
        self.send(MpvCommand::Quit).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixListener;

    #[test]
    fn parses_property_changes() {
        let m = |s| parse_message(s).unwrap();
        assert_eq!(
            m(r#"{"event":"property-change","id":1,"name":"time-pos","data":12.5}"#),
            IpcMessage::Event(PlayerEvent::TimePos(Some(12.5)))
        );
        assert_eq!(
            m(r#"{"event":"property-change","id":1,"name":"time-pos"}"#),
            IpcMessage::Event(PlayerEvent::TimePos(None))
        );
        assert_eq!(
            m(r#"{"event":"property-change","id":2,"name":"pause","data":true}"#),
            IpcMessage::Event(PlayerEvent::Pause(true))
        );
        assert_eq!(
            m(r#"{"event":"property-change","id":3,"name":"duration","data":7200}"#),
            IpcMessage::Event(PlayerEvent::Duration(Some(7200.0)))
        );
        assert_eq!(
            m(r#"{"event":"property-change","id":9,"name":"volume","data":50}"#),
            IpcMessage::Ignored
        );
    }

    #[test]
    fn parses_lifecycle_events() {
        let m = |s| parse_message(s).unwrap();
        assert_eq!(
            m(r#"{"event":"end-file","reason":"eof","playlist_entry_id":1}"#),
            IpcMessage::Event(PlayerEvent::EndFile {
                reason: EndReason::Eof,
                error: None,
                entry_id: Some(1)
            })
        );
        assert_eq!(
            m(r#"{"event":"end-file","reason":"error","file_error":"loading failed"}"#),
            IpcMessage::Event(PlayerEvent::EndFile {
                reason: EndReason::Error,
                error: Some("loading failed".into()),
                entry_id: None
            })
        );
        assert_eq!(
            m(r#"{"event":"end-file","reason":"quit"}"#),
            IpcMessage::Event(PlayerEvent::EndFile {
                reason: EndReason::Quit,
                error: None,
                entry_id: None
            })
        );
        assert_eq!(
            m(r#"{"event":"seek"}"#),
            IpcMessage::Event(PlayerEvent::Seek)
        );
        assert_eq!(
            m(r#"{"event":"playback-restart"}"#),
            IpcMessage::Event(PlayerEvent::PlaybackRestart)
        );
        assert_eq!(
            m(r#"{"event":"file-loaded"}"#),
            IpcMessage::Event(PlayerEvent::FileLoaded)
        );
        assert_eq!(
            m(r#"{"event":"shutdown"}"#),
            IpcMessage::Event(PlayerEvent::Shutdown)
        );
        assert_eq!(m(r#"{"event":"audio-reconfig"}"#), IpcMessage::Ignored);
        assert!(parse_message("not json").is_err());
    }

    #[test]
    fn parses_replies() {
        assert_eq!(
            parse_message(r#"{"request_id":4,"error":"success","data":null}"#).unwrap(),
            IpcMessage::Reply {
                request_id: 4,
                result: Ok(Value::Null)
            }
        );
        assert_eq!(
            parse_message(r#"{"request_id":5,"error":"property unavailable"}"#).unwrap(),
            IpcMessage::Reply {
                request_id: 5,
                result: Err("property unavailable".into())
            }
        );
    }

    #[test]
    fn serializes_commands() {
        let parse = |c: MpvCommand, id| -> Value {
            let line = c.to_line(id);
            assert!(line.ends_with('\n'));
            assert_eq!(line.matches('\n').count(), 1);
            serde_json::from_str(&line).unwrap()
        };
        assert_eq!(
            parse(
                MpvCommand::ObserveProperty {
                    id: 1,
                    name: "time-pos"
                },
                7
            ),
            json!({"command": ["observe_property", 1, "time-pos"], "request_id": 7})
        );
        assert_eq!(
            parse(MpvCommand::SetPause(true), 1)["command"],
            json!(["set_property", "pause", true])
        );
        assert_eq!(
            parse(
                MpvCommand::Seek {
                    seconds: -10.0,
                    mode: SeekMode::Relative
                },
                1
            )["command"],
            json!(["seek", -10.0, "relative"])
        );
        assert_eq!(
            parse(
                MpvCommand::Seek {
                    seconds: 60.0,
                    mode: SeekMode::Absolute
                },
                1
            )["command"],
            json!(["seek", 60.0, "absolute"])
        );
        assert_eq!(parse(MpvCommand::Quit, 1)["command"], json!(["quit"]));
        assert_eq!(
            parse(MpvCommand::CyclePause, 1)["command"],
            json!(["cycle", "pause"])
        );
    }

    /// A fake mpv: answers every command with success, then emits events.
    #[tokio::test]
    async fn round_trip_with_fake_mpv() {
        let dir = super::super::mpv::test_dir("ipc-roundtrip");
        let socket = dir.join("mpv.sock");
        let listener = UnixListener::bind(&socket).unwrap();

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut lines = BufReader::new(read).lines();
            let mut received = Vec::new();
            while let Some(line) = lines.next_line().await.unwrap() {
                let v: Value = serde_json::from_str(&line).unwrap();
                let id = v["request_id"].as_u64().unwrap();
                let cmd = v["command"].clone();
                received.push(cmd.clone());
                if cmd[0] == "quit" {
                    write
                        .write_all(b"{\"event\":\"end-file\",\"reason\":\"quit\"}\n{\"event\":\"shutdown\"}\n")
                        .await
                        .unwrap();
                    break;
                }
                let reply = if cmd[0] == "seek" {
                    json!({"request_id": id, "error": "property unavailable"})
                } else {
                    json!({"request_id": id, "error": "success", "data": null})
                };
                write
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
                if cmd[2] == "duration" {
                    write
                        .write_all(b"{\"event\":\"property-change\",\"id\":1,\"name\":\"time-pos\",\"data\":3.25}\n")
                        .await
                        .unwrap();
                }
            }
            received
        });

        let (ipc, mut events) = MpvIpc::connect(&socket, Duration::from_secs(2))
            .await
            .unwrap();
        ipc.observe_defaults().await.unwrap();
        assert_eq!(events.recv().await, Some(PlayerEvent::TimePos(Some(3.25))));
        ipc.set_pause(true).await.unwrap();
        let err = ipc.seek(5.0, SeekMode::Relative).await.unwrap_err();
        assert!(err.to_string().contains("property unavailable"), "{err}");
        ipc.quit().await.unwrap();
        assert_eq!(
            events.recv().await,
            Some(PlayerEvent::EndFile {
                reason: EndReason::Quit,
                error: None,
                entry_id: None
            })
        );
        assert_eq!(events.recv().await, Some(PlayerEvent::Shutdown));
        // The fake closed the socket: the event stream ends.
        assert_eq!(events.recv().await, None);

        let received = server.await.unwrap();
        assert_eq!(received.len(), 6);
        assert_eq!(received[3], json!(["set_property", "pause", true]));
        assert_eq!(received[5], json!(["quit"]));
        // A dead connection fails fast instead of hanging.
        assert!(ipc.set_pause(false).await.is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn connect_times_out_without_socket() {
        let dir = super::super::mpv::test_dir("ipc-timeout");
        let err = MpvIpc::connect(&dir.join("missing.sock"), Duration::from_millis(200))
            .await
            .err()
            .unwrap();
        assert!(err.to_string().contains("IPC socket"), "{err}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn loadfile_is_sent_but_never_debug_printed() {
        let cmd = MpvCommand::LoadFile(SecretUrl("http://h/v?api_key=secret".into()));
        assert!(
            cmd.to_line(1)
                .contains(r#"["loadfile","http://h/v?api_key=secret","replace"]"#)
        );
        assert!(!format!("{cmd:?}").contains("secret"));
    }

    #[test]
    fn sub_add_is_sent_but_never_debug_printed() {
        let cmd = MpvCommand::SubAdd(SecretUrl("http://h/s.srt?api_key=secret".into()));
        assert!(
            cmd.to_line(1)
                .contains(r#"["sub-add","http://h/s.srt?api_key=secret","select"]"#)
        );
        assert!(!format!("{cmd:?}").contains("secret"));
        // Error messages only name the command.
        assert_eq!(cmd.args()[0], "sub-add");
    }
}
