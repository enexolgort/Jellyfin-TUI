//! Where the access token is kept: the OS keyring (Secret Service on Linux,
//! Keychain on macOS) when there is one. The session file is the fallback;
//! that choice is made in [`crate::session`].
//!
//! Keyring calls can block on an unlock prompt, so they run only in the CLI
//! flow (login, logout, status, before the TUI starts), never in the TUI loop.

use anyhow::{Result, anyhow, bail};
use std::future::Future;
use std::time::Duration;

/// Service name of the keyring entries.
pub const SERVICE: &str = "jellyfin-tui";

/// Set (to anything but `0` or empty) to keep the token in the session file.
pub const NO_KEYRING_ENV: &str = "JELLYFIN_TUI_NO_KEYRING";

/// Enough to type a password into an unlock prompt, short enough not to hang forever.
const TIMEOUT: Duration = Duration::from_secs(60);

/// A place for secrets, by account name. `Err` means the store itself could
/// not be used (no keyring, locked, prompt dismissed, …); errors never contain
/// the secret.
pub trait TokenStore {
    /// The token for `account`, or `None` if there is no entry.
    fn get(&self, account: &str) -> impl Future<Output = Result<Option<String>>>;
    /// Store (or replace) the token for `account`; `label` is shown in keyring managers.
    fn set(&self, account: &str, label: &str, token: &str) -> impl Future<Output = Result<()>>;
    /// Remove the entry for `account`; a missing entry is not an error.
    fn delete(&self, account: &str) -> impl Future<Output = Result<()>>;
}

/// The OS keyring, unless disabled by [`NO_KEYRING_ENV`].
pub struct SystemKeyring {
    disabled: bool,
}

impl SystemKeyring {
    pub fn from_env() -> Self {
        let disabled = std::env::var_os(NO_KEYRING_ENV).is_some_and(|v| !v.is_empty() && v != "0");
        Self { disabled }
    }

    async fn run<T>(&self, op: impl Future<Output = Result<T>>) -> Result<T> {
        if self.disabled {
            bail!("{NO_KEYRING_ENV} is set");
        }
        tokio::time::timeout(TIMEOUT, op)
            .await
            .map_err(|_| anyhow!("the keyring did not answer within {} s", TIMEOUT.as_secs()))?
    }
}

impl TokenStore for SystemKeyring {
    async fn get(&self, account: &str) -> Result<Option<String>> {
        self.run(platform::get(account)).await
    }

    async fn set(&self, account: &str, label: &str, token: &str) -> Result<()> {
        self.run(platform::set(account, label, token)).await
    }

    async fn delete(&self, account: &str) -> Result<()> {
        self.run(platform::delete(account)).await
    }
}

/// Secret Service over D-Bus (GNOME Keyring, KWallet, KeePassXC, …), pure Rust.
#[cfg(target_os = "linux")]
mod platform {
    use super::SERVICE;
    use anyhow::{Context, Result};
    use secret_service::{EncryptionType, Error, SecretService};
    use std::collections::HashMap;

    fn attributes(account: &str) -> HashMap<&str, &str> {
        HashMap::from([("service", SERVICE), ("account", account)])
    }

    /// A readable message; none of these carry the secret.
    fn describe(e: Error) -> anyhow::Error {
        match e {
            Error::Unavailable => {
                anyhow::anyhow!("no Secret Service (D-Bus session or keyring daemon)")
            }
            Error::Prompt => anyhow::anyhow!("the keyring unlock prompt was dismissed"),
            Error::PromptDisconnected => {
                anyhow::anyhow!("the keyring went away while waiting for the unlock prompt")
            }
            Error::Locked => anyhow::anyhow!("the keyring is locked"),
            Error::NoResult => anyhow::anyhow!("the keyring has no default collection"),
            e => anyhow::anyhow!("Secret Service: {e}"),
        }
    }

    async fn connect() -> Result<SecretService<'static>> {
        SecretService::connect(EncryptionType::Dh)
            .await
            .map_err(describe)
    }

    pub async fn get(account: &str) -> Result<Option<String>> {
        let ss = connect().await?;
        let found = ss
            .search_items(attributes(account))
            .await
            .map_err(describe)?;
        let item = match (found.unlocked.first(), found.locked.first()) {
            (Some(item), _) => item,
            (None, Some(item)) => {
                item.unlock().await.map_err(describe)?;
                item
            }
            (None, None) => return Ok(None),
        };
        let secret = item.get_secret().await.map_err(describe)?;
        Ok(Some(
            String::from_utf8(secret).context("the keyring entry is not text")?,
        ))
    }

    pub async fn set(account: &str, label: &str, token: &str) -> Result<()> {
        let ss = connect().await?;
        let collection = ss.get_default_collection().await.map_err(describe)?;
        collection.ensure_unlocked().await.map_err(describe)?;
        collection
            .create_item(
                label,
                attributes(account),
                token.as_bytes(),
                true,
                "text/plain",
            )
            .await
            .map_err(describe)?;
        Ok(())
    }

    pub async fn delete(account: &str) -> Result<()> {
        let ss = connect().await?;
        let found = ss
            .search_items(attributes(account))
            .await
            .map_err(describe)?;
        for item in &found.locked {
            item.unlock().await.map_err(describe)?;
        }
        for item in found.unlocked.iter().chain(&found.locked) {
            item.delete().await.map_err(describe)?;
        }
        Ok(())
    }
}

/// The login keychain. The calls are synchronous, so they run on a blocking thread.
#[cfg(target_os = "macos")]
mod platform {
    use super::SERVICE;
    use anyhow::{Context, Result, anyhow};
    use security_framework::passwords;

    /// `errSecItemNotFound`
    const NOT_FOUND: i32 = -25300;

    async fn blocking<T: Send + 'static>(
        f: impl FnOnce() -> Result<T> + Send + 'static,
    ) -> Result<T> {
        tokio::task::spawn_blocking(f)
            .await
            .map_err(|e| anyhow!("keychain task failed: {e}"))?
    }

    pub async fn get(account: &str) -> Result<Option<String>> {
        let account = account.to_owned();
        blocking(
            move || match passwords::get_generic_password(SERVICE, &account) {
                Ok(bytes) => Ok(Some(
                    String::from_utf8(bytes).context("the keychain entry is not text")?,
                )),
                Err(e) if e.code() == NOT_FOUND => Ok(None),
                Err(e) => Err(anyhow!("Keychain error: {e}")),
            },
        )
        .await
    }

    pub async fn set(account: &str, _label: &str, token: &str) -> Result<()> {
        let (account, token) = (account.to_owned(), token.to_owned());
        blocking(move || {
            passwords::set_generic_password(SERVICE, &account, token.as_bytes())
                .map_err(|e| anyhow!("Keychain error: {e}"))
        })
        .await
    }

    pub async fn delete(account: &str) -> Result<()> {
        let account = account.to_owned();
        blocking(
            move || match passwords::delete_generic_password(SERVICE, &account) {
                Err(e) if e.code() != NOT_FOUND => Err(anyhow!("Keychain error: {e}")),
                _ => Ok(()),
            },
        )
        .await
    }
}

/// No supported keyring: always fall back to the file.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod platform {
    use anyhow::{Result, bail};

    pub async fn get(_account: &str) -> Result<Option<String>> {
        bail!("no OS keyring support on this platform")
    }

    pub async fn set(_account: &str, _label: &str, _token: &str) -> Result<()> {
        bail!("no OS keyring support on this platform")
    }

    pub async fn delete(_account: &str) -> Result<()> {
        bail!("no OS keyring support on this platform")
    }
}

/// In-memory store for tests, optionally failing like an unavailable keyring.
#[cfg(test)]
#[derive(Default)]
pub struct MemoryStore {
    pub entries: std::cell::RefCell<std::collections::HashMap<String, String>>,
    pub fail: std::cell::Cell<bool>,
}

#[cfg(test)]
impl MemoryStore {
    pub fn failing() -> Self {
        let store = Self::default();
        store.fail.set(true);
        store
    }

    fn check(&self) -> Result<()> {
        if self.fail.get() {
            bail!("no Secret Service (test)");
        }
        Ok(())
    }
}

#[cfg(test)]
impl TokenStore for MemoryStore {
    async fn get(&self, account: &str) -> Result<Option<String>> {
        self.check()?;
        Ok(self.entries.borrow().get(account).cloned())
    }

    async fn set(&self, account: &str, _label: &str, token: &str) -> Result<()> {
        self.check()?;
        self.entries
            .borrow_mut()
            .insert(account.to_owned(), token.to_owned());
        Ok(())
    }

    async fn delete(&self, account: &str) -> Result<()> {
        self.check()?;
        self.entries.borrow_mut().remove(account);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn disabled_keyring_refuses_without_touching_the_os() {
        let store = SystemKeyring { disabled: true };
        let err = store.set("u@s", "label", "tok-secret").await.unwrap_err();
        assert!(err.to_string().contains(NO_KEYRING_ENV));
        assert!(!format!("{err:#}").contains("tok-secret"));
        assert!(store.get("u@s").await.is_err());
        assert!(store.delete("u@s").await.is_err());
    }

    /// Exercises the real Secret Service backend. Run it only on a private bus
    /// with a throwaway keyring daemon, never the desktop's:
    /// `JELLYFIN_TUI_KEYRING_TEST=1 dbus-run-session -- sh -c 'echo -n test | gnome-keyring-daemon --unlock --components=secrets --daemonize; cargo test -- --ignored keyring'`
    /// with `HOME`, `XDG_DATA_HOME` and `XDG_RUNTIME_DIR` in a temporary directory.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    #[ignore = "needs dbus-run-session and a throwaway gnome-keyring-daemon"]
    async fn keyring_on_a_private_bus() {
        if std::env::var_os("JELLYFIN_TUI_KEYRING_TEST").is_none() {
            eprintln!("skipped: set JELLYFIN_TUI_KEYRING_TEST=1 and run on a private bus");
            return;
        }
        let store = SystemKeyring { disabled: false };
        let account = format!("test-{}@http://keyring.test/", std::process::id());
        assert_eq!(store.get(&account).await.unwrap(), None);
        store
            .set(&account, "jellyfin-tui test", "tok1")
            .await
            .unwrap();
        assert_eq!(store.get(&account).await.unwrap().as_deref(), Some("tok1"));
        store
            .set(&account, "jellyfin-tui test", "tok2")
            .await
            .unwrap();
        assert_eq!(store.get(&account).await.unwrap().as_deref(), Some("tok2"));
        store.delete(&account).await.unwrap();
        store.delete(&account).await.unwrap(); // twice is fine
        assert_eq!(store.get(&account).await.unwrap(), None);
    }
}
