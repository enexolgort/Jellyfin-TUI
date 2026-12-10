//! Typed client for the Jellyfin REST API. Knows nothing about the UI.

pub mod images; // item images (posters, covers, photos)
pub mod items; // browsing: item lists, seasons, episodes (TUI agent)
pub mod library; // home screen + user actions: resume, next up, latest, search, played, favorite
pub mod models;
pub mod playback; // PlaybackInfo, stream URLs, progress reporting (player agent)
#[cfg(test)]
pub(crate) mod test_server;

use anyhow::{Context, Result, anyhow, bail};
use models::*;
use reqwest::{Method, StatusCode};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::time::Duration;
use url::Url;

pub const CLIENT_NAME: &str = "jellyfin-tui";

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    base: Url,
    device_name: String,
    device_id: String,
    token: Option<String>,
}

/// Turn user input like `jellyfin.lan:8096` or `https://x/jellyfin` into a base URL
/// ending in `/`, so relative API paths join underneath it.
pub fn normalize_server_url(input: &str) -> Result<Url> {
    let input = input.trim();
    if input.is_empty() {
        bail!("server URL is empty");
    }
    let with_scheme = if input.contains("://") {
        input.to_string()
    } else {
        format!("http://{input}")
    };
    let mut url =
        Url::parse(&with_scheme).with_context(|| format!("invalid server URL {input:?}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        bail!("server URL must start with http:// or https://");
    }
    url.set_query(None);
    url.set_fragment(None);
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Ok(url)
}

/// Header values must be visible ASCII and must not break the quoted format.
fn header_safe(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != ',' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.trim().is_empty() {
        "unknown".into()
    } else {
        cleaned
    }
}

pub fn device_name() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .or_else(|| std::env::var("HOSTNAME").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "terminal".into())
}

impl Client {
    pub fn new(server_url: &str, device_id: &str) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(concat!("jellyfin-tui/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self {
            http,
            base: normalize_server_url(server_url)?,
            device_name: device_name(),
            device_id: device_id.to_string(),
            token: None,
        })
    }

    pub fn with_token(mut self, token: impl Into<String>) -> Self {
        self.token = Some(token.into());
        self
    }

    pub fn base_url(&self) -> &Url {
        &self.base
    }

    /// The `Authorization: MediaBrowser ...` header value.
    pub fn auth_header(&self) -> String {
        let mut value = format!(
            r#"MediaBrowser Client="{}", Device="{}", DeviceId="{}", Version="{}""#,
            CLIENT_NAME,
            header_safe(&self.device_name),
            header_safe(&self.device_id),
            env!("CARGO_PKG_VERSION"),
        );
        if let Some(token) = &self.token {
            value.push_str(&format!(r#", Token="{}""#, header_safe(token)));
        }
        value
    }

    fn request(&self, method: Method, path: &str) -> Result<reqwest::RequestBuilder> {
        let url = self.base.join(path.trim_start_matches('/'))?;
        Ok(self
            .http
            .request(method, url)
            .header(reqwest::header::AUTHORIZATION, self.auth_header())
            .header(reqwest::header::ACCEPT, "application/json"))
    }

    async fn send(
        &self,
        builder: reqwest::RequestBuilder,
        path: &str,
    ) -> Result<reqwest::Response> {
        let response = builder.send().await.map_err(|e| {
            // reqwest errors include the URL; ours never carry tokens in the URL here.
            anyhow!("could not reach the server ({path}): {e}")
        })?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        Err(match status {
            StatusCode::UNAUTHORIZED => {
                anyhow!("not authorized ({path}): wrong credentials or expired session")
            }
            StatusCode::FORBIDDEN => anyhow!("forbidden ({path})"),
            StatusCode::NOT_FOUND => {
                anyhow!("not found ({path}): is this a Jellyfin server, and recent enough?")
            }
            _ => anyhow!("server returned {status} for {path}"),
        })
    }

    async fn get<T: DeserializeOwned>(&self, path: &str, query: &[(&str, &str)]) -> Result<T> {
        let response = self
            .send(self.request(Method::GET, path)?.query(query), path)
            .await?;
        response
            .json()
            .await
            .with_context(|| format!("unexpected response from {path}"))
    }

    async fn post<B: Serialize, T: DeserializeOwned>(&self, path: &str, body: &B) -> Result<T> {
        let response = self
            .send(self.request(Method::POST, path)?.json(body), path)
            .await?;
        response
            .json()
            .await
            .with_context(|| format!("unexpected response from {path}"))
    }

    /// Generic request for endpoint modules: sends `body` as JSON when given,
    /// returns the successful response (errors are mapped like everywhere else).
    #[allow(dead_code)]
    async fn execute(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&serde_json::Value>,
    ) -> Result<reqwest::Response> {
        let mut builder = self.request(method, path)?.query(query);
        if let Some(body) = body {
            builder = builder.json(body);
        }
        self.send(builder, path).await
    }

    /// Like `execute`, then decode the JSON response.
    #[allow(dead_code)]
    async fn execute_json<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&serde_json::Value>,
    ) -> Result<T> {
        let response = self.execute(method, path, query, body).await?;
        response
            .json()
            .await
            .with_context(|| format!("unexpected response from {path}"))
    }

    /// The access token, for URLs handed to external programs (mpv).
    /// Such URLs contain a secret: never log or display them.
    #[allow(dead_code)]
    fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    // --- System ---------------------------------------------------------------

    pub async fn public_info(&self) -> Result<PublicSystemInfo> {
        self.get("System/Info/Public", &[]).await
    }

    // --- Authentication -------------------------------------------------------

    pub async fn authenticate_by_name(
        &self,
        username: &str,
        password: &str,
    ) -> Result<AuthenticationResult> {
        #[derive(Serialize)]
        #[serde(rename_all = "PascalCase")]
        struct Body<'a> {
            username: &'a str,
            pw: &'a str,
        }
        self.post(
            "Users/AuthenticateByName",
            &Body {
                username,
                pw: password,
            },
        )
        .await
    }

    pub async fn quick_connect_initiate(&self) -> Result<QuickConnectResult> {
        let path = "QuickConnect/Initiate";
        let response = self.send(self.request(Method::POST, path)?, path).await.map_err(|e| {
            anyhow!("{e}\nQuick Connect may be disabled on this server (Dashboard → General → Quick Connect)")
        })?;
        Ok(response.json().await?)
    }

    pub async fn quick_connect_state(&self, secret: &str) -> Result<QuickConnectResult> {
        self.get("QuickConnect/Connect", &[("secret", secret)])
            .await
    }

    pub async fn authenticate_with_quick_connect(
        &self,
        secret: &str,
    ) -> Result<AuthenticationResult> {
        #[derive(Serialize)]
        #[serde(rename_all = "PascalCase")]
        struct Body<'a> {
            secret: &'a str,
        }
        self.post("Users/AuthenticateWithQuickConnect", &Body { secret })
            .await
    }

    /// Ends the session on the server (revokes the token).
    pub async fn logout(&self) -> Result<()> {
        let path = "Sessions/Logout";
        self.send(self.request(Method::POST, path)?, path).await?;
        Ok(())
    }

    // --- Library --------------------------------------------------------------

    /// The user's top-level libraries ("views"). Jellyfin 10.9+.
    pub async fn user_views(&self, user_id: &str) -> Result<ItemsResult<BaseItem>> {
        self.get("UserViews", &[("userId", user_id)]).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_server_urls() {
        let cases = [
            ("jellyfin.lan:8096", "http://jellyfin.lan:8096/"),
            ("https://media.example.com", "https://media.example.com/"),
            (
                "https://example.com/jellyfin",
                "https://example.com/jellyfin/",
            ),
            (
                "  http://10.0.0.2:8096/web/?x=1#/home  ",
                "http://10.0.0.2:8096/web/",
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(
                normalize_server_url(input).unwrap().as_str(),
                expected,
                "{input}"
            );
        }
        assert!(normalize_server_url("").is_err());
        assert!(normalize_server_url("ftp://x").is_err());
    }

    #[test]
    fn api_paths_join_under_subpath() {
        let client = Client::new("https://example.com/jellyfin", "dev").unwrap();
        let url = client.base_url().join("System/Info/Public").unwrap();
        assert_eq!(
            url.as_str(),
            "https://example.com/jellyfin/System/Info/Public"
        );
    }

    #[test]
    fn auth_header_includes_token_only_when_logged_in() {
        let mut client = Client::new("localhost:8096", "abc123").unwrap();
        client.device_name = "my \"box\", ünï".into();
        let header = client.auth_header();
        assert!(header.starts_with(r#"MediaBrowser Client="jellyfin-tui", Device="my _box__ _n_", DeviceId="abc123", Version=""#));
        assert!(!header.contains("Token="));
        let header = client.with_token("tok").auth_header();
        assert!(header.ends_with(r#", Token="tok""#));
    }
}
