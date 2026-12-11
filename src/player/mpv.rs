//! Launching mpv. The stream URL embeds the access token, so the command line
//! is never printed or put into error messages.

use super::ipc::{MpvIpc, PlayerEvent};
use super::tracks::MpvTrack;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::{Child, Command};
use tokio::sync::mpsc;

/// How to launch mpv.
#[derive(Debug, Clone)]
pub struct PlayerOptions {
    /// The mpv executable.
    pub program: PathBuf,
    /// Let mpv use the terminal (stdin/stdout/stderr inherited). Needed for
    /// audio-only playback in the terminal; the TUI must release the screen.
    /// When false, mpv runs with `--no-terminal` and null stdio.
    pub terminal: bool,
    /// Extra arguments, appended after ours so they can override them
    /// (e.g. `--no-video`, `--fs`, `--profile=…`).
    pub extra_args: Vec<String>,
    /// How long to wait for the IPC socket after spawning mpv.
    pub connect_timeout: Duration,
}

impl Default for PlayerOptions {
    fn default() -> Self {
        Self {
            program: PathBuf::from("mpv"),
            terminal: false,
            extra_args: Vec::new(),
            connect_timeout: Duration::from_secs(10),
        }
    }
}

/// How to start mpv. The URL is not part of it: it is sent afterwards over
/// IPC with [`MpvIpc::load_file`](super::ipc::MpvIpc::load_file), so the token
/// never appears on mpv's command line.
pub struct LaunchSpec<'a> {
    pub title: &'a str,
    /// Resume position in seconds.
    pub start_seconds: Option<f64>,
    /// `--aid` (mpv's own track id; contains no secret). `None`: mpv decides.
    pub aid: Option<MpvTrack>,
    /// `--sid` (mpv's own track id or `no`). `None`: mpv decides.
    pub sid: Option<MpvTrack>,
}

/// A running mpv with its IPC socket. Killing on drop keeps an aborted
/// playback task from leaving mpv behind; the socket file is removed on drop.
pub struct MpvProcess {
    pub child: Child,
    socket: PathBuf,
}

impl MpvProcess {
    /// Spawn mpv and connect to its IPC socket.
    pub async fn launch(
        options: &PlayerOptions,
        spec: &LaunchSpec<'_>,
    ) -> Result<(Self, MpvIpc, mpsc::UnboundedReceiver<PlayerEvent>)> {
        let socket = socket_path();
        let _ = std::fs::remove_file(&socket);
        let args = mpv_args(options, spec, &socket);
        let mut command = Command::new(&options.program);
        command.args(&args).kill_on_drop(true);
        if options.terminal {
            command
                .stdin(Stdio::inherit())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit());
        } else {
            command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
        }
        let child = command.spawn().with_context(|| {
            format!(
                "could not start {}: is mpv installed and on PATH?",
                options.program.display()
            )
        })?;
        let mut process = MpvProcess { child, socket };
        let connected = tokio::select! {
            r = MpvIpc::connect(&process.socket, options.connect_timeout) => r,
            status = process.child.wait() => {
                let status = status.context("waiting for mpv")?;
                bail!("mpv exited during startup ({status}); check its arguments and configuration")
            }
        };
        let (ipc, events) = connected?;
        Ok((process, ipc, events))
    }

    /// Wait for mpv to exit, killing it after `grace`.
    pub async fn finish(&mut self, grace: Duration) {
        if tokio::time::timeout(grace, self.child.wait())
            .await
            .is_err()
        {
            let _ = self.child.kill().await;
        }
    }
}

impl Drop for MpvProcess {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket);
    }
}

/// Arguments for mpv. No URL: mpv starts idle and gets the file over IPC.
pub fn mpv_args(options: &PlayerOptions, spec: &LaunchSpec<'_>, socket: &Path) -> Vec<String> {
    let mut args = vec![
        format!("--input-ipc-server={}", socket.display()),
        format!("--force-media-title={}", spec.title),
        // Wait for the file over IPC, then exit when it ends so we see the end of playback.
        "--idle=once".to_string(),
        "--keep-open=no".to_string(),
    ];
    if !options.terminal {
        args.push("--no-terminal".to_string());
    }
    if let Some(start) = spec.start_seconds.filter(|s| *s > 0.0) {
        args.push(format!("--start={start:.3}"));
    }
    if let Some(aid) = spec.aid {
        args.push(format!("--aid={}", aid.value()));
    }
    if let Some(sid) = spec.sid {
        args.push(format!("--sid={}", sid.value()));
    }
    args.extend(options.extra_args.iter().cloned());
    args
}

/// A fresh socket path in `$XDG_RUNTIME_DIR` (private to the user) or the temp dir.
pub fn socket_path() -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|d| d.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    dir.join(format!(
        "jellyfin-tui-mpv-{}-{}.sock",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ))
}

/// A unique, empty directory for tests.
#[cfg(test)]
pub fn test_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "jellyfin-tui-test-{name}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_arguments() {
        let spec = LaunchSpec {
            title: "Show - S01E02 - Pilot",
            start_seconds: Some(90.5),
            aid: Some(MpvTrack::Id(2)),
            sid: Some(MpvTrack::Off),
        };
        let options = PlayerOptions {
            extra_args: vec!["--fs".into()],
            ..Default::default()
        };
        let args = mpv_args(&options, &spec, Path::new("/run/x.sock"));
        assert_eq!(args[0], "--input-ipc-server=/run/x.sock");
        assert_eq!(args[1], "--force-media-title=Show - S01E02 - Pilot");
        assert!(args.contains(&"--no-terminal".to_string()));
        assert!(args.contains(&"--start=90.500".to_string()));
        assert!(args.contains(&"--idle=once".to_string()));
        assert!(args.contains(&"--aid=2".to_string()));
        assert!(args.contains(&"--sid=no".to_string()));
        assert_eq!(args.last().unwrap(), "--fs");
        assert!(
            !args
                .iter()
                .any(|a| a.contains("api_key") || a.contains("://"))
        );

        let spec = LaunchSpec {
            start_seconds: None,
            aid: None,
            sid: Some(MpvTrack::Id(1)),
            ..spec
        };
        let options = PlayerOptions {
            terminal: true,
            ..Default::default()
        };
        let args = mpv_args(&options, &spec, Path::new("/run/x.sock"));
        assert!(!args.iter().any(|a| a.starts_with("--start")));
        assert!(!args.iter().any(|a| a.starts_with("--aid")));
        assert!(args.contains(&"--sid=1".to_string()));
        assert!(!args.contains(&"--no-terminal".to_string()));
    }

    #[test]
    fn socket_paths_are_unique() {
        let a = socket_path();
        let b = socket_path();
        assert_ne!(a, b);
        assert!(a.to_string_lossy().ends_with(".sock"));
        // sockaddr_un.sun_path is limited to 108 bytes.
        assert!(a.as_os_str().len() < 108);
    }

    #[tokio::test]
    async fn missing_mpv_is_a_clear_error() {
        let options = PlayerOptions {
            program: PathBuf::from("/nonexistent/mpv"),
            ..Default::default()
        };
        let spec = LaunchSpec {
            title: "t",
            start_seconds: None,
            aid: None,
            sid: None,
        };
        let err = MpvProcess::launch(&options, &spec).await.err().unwrap();
        let text = format!("{err:#}");
        assert!(text.contains("is mpv installed"), "{text}");
        assert!(!text.contains("secret"));
    }

    /// Launches the real mpv (idle, no audio/video) and checks the IPC handshake.
    /// Run with `cargo test -- --ignored`.
    #[tokio::test]
    #[ignore = "needs mpv installed"]
    async fn real_mpv_handshake() {
        use super::super::ipc::MpvCommand;
        let socket = socket_path();
        let mut child = Command::new("mpv")
            .args([
                "--idle=yes",
                "--no-video",
                "--ao=null",
                "--no-config",
                "--no-terminal",
                &format!("--input-ipc-server={}", socket.display()),
            ])
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let (ipc, mut events) = MpvIpc::connect(&socket, Duration::from_secs(10))
            .await
            .unwrap();
        ipc.observe_defaults().await.unwrap();
        ipc.set_pause(true).await.unwrap();
        // The pause change is observed (wait for it: some mpv versions drop
        // pending notifications when told to quit).
        let saw_pause = tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(ev) = events.recv().await {
                if ev == PlayerEvent::Pause(true) {
                    return true;
                }
            }
            false
        })
        .await
        .unwrap_or(false);
        assert!(saw_pause, "no pause notification");
        // With no file loaded, seeking fails cleanly.
        assert!(
            ipc.request(MpvCommand::Seek {
                seconds: 1.0,
                mode: super::super::ipc::SeekMode::Relative
            })
            .await
            .is_err()
        );
        ipc.quit().await.unwrap();
        // The event stream ends when mpv exits.
        let closed = loop {
            match tokio::time::timeout(Duration::from_secs(5), events.recv()).await {
                Ok(Some(_)) => {}
                Ok(None) => break true,
                Err(_) => break false,
            }
        };
        assert!(closed, "event stream did not end after quit");
        child.wait().await.unwrap();
        let _ = std::fs::remove_file(socket);
    }
}
