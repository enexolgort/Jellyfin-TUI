//! Config file and saved session, stored in the XDG directories.
//!
//! - config:  `$XDG_CONFIG_HOME/jellyfin-tui/config.toml` (server, username, device id)
//! - session: `$XDG_DATA_HOME/jellyfin-tui/session.toml` (access token, mode 0600)

use anyhow::{Context, Result, anyhow};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Config {
    /// Base URL of the Jellyfin server, e.g. `https://jellyfin.example.com`.
    pub server_url: Option<String>,
    /// Last username used to log in (pre-fills the prompt).
    pub username: Option<String>,
    /// Stable identifier for this installation, sent with every request.
    pub device_id: String,
    /// Enable mouse support in the TUI.
    #[serde(default = "default_true")]
    pub mouse: bool,
    /// When an item ends, play the next track / episode automatically.
    #[serde(default = "default_true")]
    pub autoplay: bool,
    /// Show posters, covers and photos in the terminal.
    #[serde(default = "default_true")]
    pub images: bool,
    /// Tell the desktop what plays (MPRIS on Linux): status bars, media keys, playerctl.
    #[serde(default = "default_true")]
    pub mpris: bool,
    /// Custom keybindings (`[keys]`): action name → key(s); unlisted actions keep
    /// their defaults. Checked when the TUI starts (`tui::keymap`).
    #[serde(default, skip_serializing_if = "KeyBindings::is_empty")]
    pub keys: KeyBindings,
}

/// The `[keys]` table: action name (`play`, `next`, …) → one key or a list of keys.
pub type KeyBindings = std::collections::BTreeMap<String, KeyList>;

/// `play = "p"` or `next = ["n", "Right"]`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(
    untagged,
    expecting = "a key such as \"p\" or a list of keys such as [\"n\", \"Right\"]"
)]
pub enum KeyList {
    One(String),
    Many(Vec<String>),
}

impl KeyList {
    pub fn keys(&self) -> Vec<&str> {
        match self {
            KeyList::One(key) => vec![key.as_str()],
            KeyList::Many(keys) => keys.iter().map(String::as_str).collect(),
        }
    }
}

fn default_true() -> bool {
    true
}

impl Default for Config {
    fn default() -> Self {
        Self {
            server_url: None,
            username: None,
            device_id: uuid::Uuid::new_v4().simple().to_string(),
            mouse: true,
            autoplay: true,
            images: true,
            mpris: true,
            keys: KeyBindings::new(),
        }
    }
}

/// A logged-in session. Contains a secret: never log it.
#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct Session {
    pub server_url: String,
    pub user_id: String,
    pub user_name: String,
    pub access_token: String,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("server_url", &self.server_url)
            .field("user_id", &self.user_id)
            .field("user_name", &self.user_name)
            .field("access_token", &"<redacted>")
            .finish()
    }
}

/// Where files live. Separate from the logic so tests can use a temp dir.
#[derive(Debug, Clone)]
pub struct Paths {
    pub config_file: PathBuf,
    pub session_file: PathBuf,
    /// Sort and filter choices per library / folder.
    pub views_file: PathBuf,
}

impl Paths {
    pub fn from_xdg() -> Result<Self> {
        let dirs = ProjectDirs::from("", "", "jellyfin-tui")
            .ok_or_else(|| anyhow!("could not determine a home directory"))?;
        Ok(Self {
            config_file: dirs.config_dir().join("config.toml"),
            session_file: dirs.data_dir().join("session.toml"),
            views_file: dirs.data_dir().join("views.toml"),
        })
    }

    #[cfg(test)]
    pub fn in_dir(dir: &Path) -> Self {
        Self {
            config_file: dir.join("config.toml"),
            session_file: dir.join("session.toml"),
            views_file: dir.join("views.toml"),
        }
    }
}

impl Config {
    /// Load the config, creating it (with a fresh device id) if it does not exist yet.
    pub fn load_or_create(paths: &Paths) -> Result<Self> {
        match fs::read_to_string(&paths.config_file) {
            Ok(text) => toml::from_str(&text)
                .with_context(|| format!("invalid config file {}", paths.config_file.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let config = Config::default();
                config.save(paths)?;
                Ok(config)
            }
            Err(e) => Err(e).with_context(|| format!("reading {}", paths.config_file.display())),
        }
    }

    pub fn save(&self, paths: &Paths) -> Result<()> {
        write_file(&paths.config_file, &toml::to_string_pretty(self)?, false)
    }
}

impl Session {
    pub fn load(paths: &Paths) -> Result<Option<Self>> {
        match fs::read_to_string(&paths.session_file) {
            Ok(text) => Ok(Some(toml::from_str(&text).with_context(|| {
                format!("invalid session file {}", paths.session_file.display())
            })?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("reading {}", paths.session_file.display())),
        }
    }

    pub fn save(&self, paths: &Paths) -> Result<()> {
        write_file(&paths.session_file, &toml::to_string_pretty(self)?, true)
    }

    pub fn delete(paths: &Paths) -> Result<()> {
        match fs::remove_file(&paths.session_file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}

/// Write a file, creating parent dirs. `private` restricts it to the owner (0600 on Unix).
fn write_file(path: &Path, contents: &str, private: bool) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    let mut file = options
        .open(path)
        .with_context(|| format!("writing {}", path.display()))?;
    // `mode` only applies on creation; tighten an existing file too.
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(contents.as_bytes())?;
    Ok(())
}

/// Sort and filter choices, by folder id. Only non-default views are stored.
pub type Views = std::collections::BTreeMap<String, crate::api::items::ListView>;

#[derive(Default, Serialize, Deserialize)]
struct ViewsFile {
    #[serde(default)]
    views: Views,
}

/// Saved views; a missing or unreadable file means none (they are only a convenience).
pub fn load_views(path: &Path) -> Views {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| toml::from_str::<ViewsFile>(&text).ok())
        .map(|file| file.views)
        .unwrap_or_default()
}

pub fn save_views(path: &Path, views: &Views) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let text = toml::to_string(&ViewsFile {
        views: views.clone(),
    })?;
    // write then rename, so a crash never leaves half a file
    let tmp = path.with_extension("toml.tmp");
    fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
    fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("jellyfin-tui-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn config_is_created_once_with_stable_device_id() {
        let dir = temp_dir("config");
        let paths = Paths::in_dir(&dir);
        let first = Config::load_or_create(&paths).unwrap();
        let second = Config::load_or_create(&paths).unwrap();
        assert_eq!(first.device_id, second.device_id);
        assert_eq!(first.device_id.len(), 32);
        assert!(second.mouse);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn keys_table_is_read_and_kept_on_save() {
        let dir = temp_dir("keys");
        let paths = Paths::in_dir(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            &paths.config_file,
            "device_id = \"d\"\n[keys]\nplay = \"Enter\"\nnext = [\"N\", \"Right\"]\n",
        )
        .unwrap();
        let mut config = Config::load_or_create(&paths).unwrap();
        assert_eq!(config.keys["play"], KeyList::One("Enter".into()));
        assert_eq!(config.keys["next"].keys(), ["N", "Right"]);
        // saving (e.g. after login) keeps the bindings
        config.username = Some("alice".into());
        config.save(&paths).unwrap();
        assert_eq!(Config::load_or_create(&paths).unwrap(), config);
        // no [keys]: no table written
        let plain = Config::default();
        assert!(!toml::to_string_pretty(&plain).unwrap().contains("[keys]"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn session_roundtrip_is_private_and_deletable() {
        let dir = temp_dir("session");
        let paths = Paths::in_dir(&dir);
        assert_eq!(Session::load(&paths).unwrap(), None);
        let session = Session {
            server_url: "http://localhost:8096/".into(),
            user_id: "u1".into(),
            user_name: "alice".into(),
            access_token: "secret".into(),
        };
        session.save(&paths).unwrap();
        assert_eq!(Session::load(&paths).unwrap(), Some(session.clone()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&paths.session_file)
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert!(!format!("{session:?}").contains("secret"));
        Session::delete(&paths).unwrap();
        Session::delete(&paths).unwrap(); // deleting twice is fine
        assert_eq!(Session::load(&paths).unwrap(), None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn views_round_trip_and_tolerate_a_bad_file() {
        use crate::api::items::{ListView, PlayedFilter, SortField};
        let dir = std::env::temp_dir().join(format!("jftui-views-{}", std::process::id()));
        let path = dir.join("nested").join("views.toml");
        assert!(load_views(&path).is_empty(), "missing file: no views");
        let mut views = Views::new();
        views.insert(
            "lib1".into(),
            ListView {
                sort: SortField::DateAdded,
                descending: true,
                played: PlayedFilter::Unplayed,
                favorites: false,
                genre: Some("Drama".into()),
            },
        );
        save_views(&path, &views).unwrap();
        assert_eq!(load_views(&path), views);
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("date_added") && text.contains("unplayed"),
            "{text}"
        );
        fs::write(&path, "not [valid").unwrap();
        assert!(load_views(&path).is_empty());
        let _ = fs::remove_dir_all(dir);
    }
}
