//! The saved login: `$XDG_DATA_HOME/jellyfin-tui/session.toml` (mode 0600).
//!
//! The file holds the server, the user and `token_store`, which says where the
//! access token is: `"keyring"` (the OS keyring, see [`crate::secrets`]) or
//! `"file"` (an `access_token` key in the same file). Files from before
//! v0.8.0 have `access_token` and no `token_store`; they are moved into the
//! keyring on the next load when it is available.

use crate::config::{Paths, write_file};
use crate::secrets::{SERVICE, TokenStore};
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::fs;

/// Where the access token is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TokenLocation {
    /// The OS keyring (Secret Service / Keychain).
    Keyring,
    /// The session file itself.
    File,
}

impl std::fmt::Display for TokenLocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            TokenLocation::Keyring => "keyring",
            TokenLocation::File => "file",
        })
    }
}

/// A logged-in session. Contains a secret: never log it.
#[derive(Clone, PartialEq)]
pub struct Session {
    pub server_url: String,
    pub user_id: String,
    pub user_name: String,
    pub access_token: String,
    pub token_store: TokenLocation,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("server_url", &self.server_url)
            .field("user_id", &self.user_id)
            .field("user_name", &self.user_name)
            .field("access_token", &"<redacted>")
            .field("token_store", &self.token_store)
            .finish()
    }
}

/// `session.toml` as written. No `Debug`: it may contain the token.
#[derive(Serialize, Deserialize)]
struct SessionFile {
    server_url: String,
    user_id: String,
    user_name: String,
    /// Missing in files from before the keyring support.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    token_store: Option<TokenLocation>,
    /// Only when `token_store` is `file` (or missing, in old files).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    access_token: Option<String>,
}

impl SessionFile {
    fn read(paths: &Paths) -> Result<Option<Self>> {
        let path = &paths.session_file;
        match fs::read_to_string(path) {
            Ok(text) => Ok(Some(toml::from_str(&text).map_err(|_| {
                // toml's message quotes the offending line, which may be the token
                anyhow!("invalid session file {}", path.display())
            })?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    fn write(&self, paths: &Paths) -> Result<()> {
        write_file(&paths.session_file, &toml::to_string_pretty(self)?, true)
    }

    fn account(&self) -> String {
        account(&self.user_id, &self.server_url)
    }
}

/// Keyring account of a session: `<user_id>@<server_url>`.
fn account(user_id: &str, server_url: &str) -> String {
    format!("{user_id}@{server_url}")
}

impl Session {
    pub fn keyring_account(&self) -> String {
        account(&self.user_id, &self.server_url)
    }

    fn to_file(&self) -> SessionFile {
        SessionFile {
            server_url: self.server_url.clone(),
            user_id: self.user_id.clone(),
            user_name: self.user_name.clone(),
            token_store: Some(self.token_store),
            access_token: (self.token_store == TokenLocation::File)
                .then(|| self.access_token.clone()),
        }
    }

    /// The saved session, with its token from wherever it is stored. An old
    /// file with the token in it is moved into the keyring when possible;
    /// otherwise it keeps working as it is.
    pub async fn load(paths: &Paths, store: &impl TokenStore) -> Result<Option<Self>> {
        let Some(file) = SessionFile::read(paths)? else {
            return Ok(None);
        };
        let account = file.account();
        let mut session = Session {
            server_url: file.server_url,
            user_id: file.user_id,
            user_name: file.user_name,
            access_token: String::new(),
            token_store: file.token_store.unwrap_or(TokenLocation::File),
        };
        match (file.token_store, file.access_token) {
            (Some(TokenLocation::Keyring), _) => {
                session.access_token = store
                    .get(&account)
                    .await
                    .context("reading the access token from the OS keyring")?
                    .ok_or_else(|| {
                        anyhow!(
                            "the access token is missing from the OS keyring; run `jellyfin-tui login`"
                        )
                    })?;
            }
            (Some(TokenLocation::File), Some(token)) => session.access_token = token,
            (None, Some(token)) => {
                session.access_token = token;
                session.migrate(paths, store).await;
            }
            (_, None) => bail!(
                "{} has no access token; run `jellyfin-tui login`",
                paths.session_file.display()
            ),
        }
        Ok(Some(session))
    }

    /// Move the token of an old-format file into the keyring; on any failure
    /// stay in the file and try again next time.
    async fn migrate(&mut self, paths: &Paths, store: &impl TokenStore) {
        let account = self.keyring_account();
        if store
            .set(&account, &self.keyring_label(), &self.access_token)
            .await
            .is_err()
        {
            return;
        }
        self.token_store = TokenLocation::Keyring;
        if self.to_file().write(paths).is_err() {
            // the file still has the token; don't leave a second copy behind
            self.token_store = TokenLocation::File;
            let _ = store.delete(&account).await;
        }
    }

    fn keyring_label(&self) -> String {
        format!("{SERVICE}: {} on {}", self.user_name, self.server_url)
    }

    /// Save the session: the token in the keyring if it takes it, otherwise
    /// in the file. Sets `token_store`; returns why the keyring was not used.
    pub async fn save(&mut self, paths: &Paths, store: &impl TokenStore) -> Result<Option<String>> {
        let previous = SessionFile::read(paths).ok().flatten();
        let account = self.keyring_account();
        let fallback = match store
            .set(&account, &self.keyring_label(), &self.access_token)
            .await
        {
            Ok(()) => {
                self.token_store = TokenLocation::Keyring;
                None
            }
            Err(e) => {
                self.token_store = TokenLocation::File;
                Some(format!("{e:#}"))
            }
        };
        if let Err(e) = self.to_file().write(paths) {
            if self.token_store == TokenLocation::Keyring {
                let _ = store.delete(&account).await;
            }
            return Err(e);
        }
        // A previous login's token in the keyring is no longer referenced.
        if let Some(previous) = previous
            && previous.token_store == Some(TokenLocation::Keyring)
            && (previous.account() != account || self.token_store == TokenLocation::File)
        {
            let _ = store.delete(&previous.account()).await;
        }
        Ok(fallback)
    }

    /// Forget the saved session: the keyring entry and the file. Returns a
    /// warning if the keyring entry could not be removed (the file is removed
    /// anyway).
    pub async fn delete(paths: &Paths, store: &impl TokenStore) -> Result<Option<String>> {
        let mut warning = None;
        if let Ok(Some(file)) = SessionFile::read(paths)
            && file.token_store == Some(TokenLocation::Keyring)
            && let Err(e) = store.delete(&file.account()).await
        {
            warning = Some(format!(
                "could not remove the token from the OS keyring: {e:#}"
            ));
        }
        match fs::remove_file(&paths.session_file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(e)
                    .with_context(|| format!("removing {}", paths.session_file.display()));
            }
            _ => {}
        }
        Ok(warning)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemoryStore;
    use std::path::PathBuf;

    const TOKEN: &str = "tok-0123456789abcdef";

    fn temp_paths(name: &str) -> (PathBuf, Paths) {
        let dir = std::env::temp_dir().join(format!(
            "jellyfin-tui-session-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let paths = Paths::in_dir(&dir);
        (dir, paths)
    }

    fn session() -> Session {
        Session {
            server_url: "http://localhost:8096/".into(),
            user_id: "u1".into(),
            user_name: "alice".into(),
            access_token: TOKEN.into(),
            token_store: TokenLocation::File,
        }
    }

    fn file_text(paths: &Paths) -> String {
        fs::read_to_string(&paths.session_file).unwrap()
    }

    #[cfg(unix)]
    fn mode(paths: &Paths) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(&paths.session_file)
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    }

    #[tokio::test]
    async fn saves_the_token_in_the_keyring_and_not_in_the_file() {
        let (dir, paths) = temp_paths("keyring");
        let store = MemoryStore::default();
        assert_eq!(Session::load(&paths, &store).await.unwrap(), None);
        let mut s = session();
        assert_eq!(s.save(&paths, &store).await.unwrap(), None);
        assert_eq!(s.token_store, TokenLocation::Keyring);
        let text = file_text(&paths);
        assert!(!text.contains(TOKEN), "{text}");
        assert!(text.contains("token_store = \"keyring\""), "{text}");
        assert_eq!(
            store
                .entries
                .borrow()
                .get("u1@http://localhost:8096/")
                .map(String::as_str),
            Some(TOKEN)
        );
        #[cfg(unix)]
        assert_eq!(mode(&paths), 0o600);
        assert_eq!(Session::load(&paths, &store).await.unwrap(), Some(s));
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn falls_back_to_a_private_file_when_the_keyring_fails() {
        let (dir, paths) = temp_paths("fallback");
        let store = MemoryStore::failing();
        let mut s = session();
        s.token_store = TokenLocation::Keyring; // save decides, not the caller
        let reason = s.save(&paths, &store).await.unwrap().expect("a reason");
        assert!(reason.contains("no Secret Service"), "{reason}");
        assert!(!reason.contains(TOKEN));
        assert_eq!(s.token_store, TokenLocation::File);
        let text = file_text(&paths);
        assert!(text.contains("token_store = \"file\""), "{text}");
        assert!(text.contains(TOKEN));
        #[cfg(unix)]
        assert_eq!(mode(&paths), 0o600);
        // file sessions load without the keyring
        assert_eq!(
            Session::load(&paths, &store).await.unwrap(),
            Some(s.clone())
        );
        // and stay in the file once a keyring shows up (no surprise migration)
        let store = MemoryStore::default();
        assert_eq!(Session::load(&paths, &store).await.unwrap(), Some(s));
        assert!(store.entries.borrow().is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn migrates_an_old_file_into_the_keyring() {
        let (dir, paths) = temp_paths("migrate");
        write_file(
            &paths.session_file,
            &format!(
                "server_url = \"http://localhost:8096/\"\nuser_id = \"u1\"\nuser_name = \"alice\"\naccess_token = \"{TOKEN}\"\n"
            ),
            true,
        )
        .unwrap();
        let store = MemoryStore::default();
        let loaded = Session::load(&paths, &store).await.unwrap().unwrap();
        assert_eq!(loaded.access_token, TOKEN);
        assert_eq!(loaded.token_store, TokenLocation::Keyring);
        let text = file_text(&paths);
        assert!(!text.contains(TOKEN), "{text}");
        assert!(text.contains("token_store = \"keyring\""));
        #[cfg(unix)]
        assert_eq!(mode(&paths), 0o600);
        assert_eq!(Session::load(&paths, &store).await.unwrap(), Some(loaded));
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn an_old_file_keeps_working_without_a_keyring() {
        let (dir, paths) = temp_paths("legacy");
        let old = "server_url = \"http://localhost:8096/\"\nuser_id = \"u1\"\nuser_name = \"alice\"\naccess_token = \"tok-0123456789abcdef\"\n";
        write_file(&paths.session_file, old, true).unwrap();
        let store = MemoryStore::failing();
        let loaded = Session::load(&paths, &store).await.unwrap().unwrap();
        assert_eq!(loaded, session());
        assert_eq!(file_text(&paths), old, "left untouched, retried next time");
        // the keyring appears later: migrated then
        let store = MemoryStore::default();
        let loaded = Session::load(&paths, &store).await.unwrap().unwrap();
        assert_eq!(loaded.token_store, TokenLocation::Keyring);
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn keyring_errors_and_missing_entries_are_reported_without_the_token() {
        let (dir, paths) = temp_paths("missing");
        let store = MemoryStore::default();
        let mut s = session();
        s.save(&paths, &store).await.unwrap();
        store.fail.set(true);
        let err = Session::load(&paths, &store).await.unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("OS keyring") && !msg.contains(TOKEN), "{msg}");
        store.fail.set(false);
        store.entries.borrow_mut().clear();
        let msg = format!("{:#}", Session::load(&paths, &store).await.unwrap_err());
        assert!(msg.contains("login"), "{msg}");
        // a corrupt file's error doesn't quote its contents
        fs::write(&paths.session_file, format!("access_token = {TOKEN}\n")).unwrap();
        let msg = format!("{:#}", Session::load(&paths, &store).await.unwrap_err());
        assert!(
            msg.contains("invalid session file") && !msg.contains(TOKEN),
            "{msg}"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn delete_removes_the_keyring_entry_and_the_file() {
        let (dir, paths) = temp_paths("delete");
        let store = MemoryStore::default();
        store
            .entries
            .borrow_mut()
            .insert("other@x".into(), "keep".into());
        let mut s = session();
        s.save(&paths, &store).await.unwrap();
        assert_eq!(Session::delete(&paths, &store).await.unwrap(), None);
        assert!(!paths.session_file.exists());
        assert_eq!(store.entries.borrow().len(), 1, "only this session's entry");
        // twice is fine
        assert_eq!(Session::delete(&paths, &store).await.unwrap(), None);
        assert_eq!(Session::load(&paths, &store).await.unwrap(), None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn delete_removes_the_file_even_if_the_keyring_fails() {
        let (dir, paths) = temp_paths("delete-fail");
        let store = MemoryStore::default();
        let mut s = session();
        s.save(&paths, &store).await.unwrap();
        store.fail.set(true);
        let warning = Session::delete(&paths, &store).await.unwrap().unwrap();
        assert!(warning.contains("keyring") && !warning.contains(TOKEN));
        assert!(!paths.session_file.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_new_login_drops_the_previous_keyring_entry() {
        let (dir, paths) = temp_paths("relogin");
        let store = MemoryStore::default();
        session().save(&paths, &store).await.unwrap();
        let mut other = Session {
            user_id: "u2".into(),
            ..session()
        };
        other.save(&paths, &store).await.unwrap();
        let entries = store.entries.borrow().clone();
        assert_eq!(entries.len(), 1);
        assert!(entries.contains_key("u2@http://localhost:8096/"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn debug_never_shows_the_token() {
        let s = session();
        let debug = format!("{s:?}");
        assert!(!debug.contains(TOKEN), "{debug}");
        assert!(debug.contains("alice"));
    }
}
