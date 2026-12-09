//! Jellyfin API response types (only the fields we use).

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct PublicSystemInfo {
    pub server_name: Option<String>,
    pub version: Option<String>,
}

impl PublicSystemInfo {
    /// `(major, minor)` of the server version, if it parses.
    pub fn version_tuple(&self) -> Option<(u32, u32)> {
        let mut parts = self.version.as_deref()?.split('.');
        Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct User {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct AuthenticationResult {
    pub user: User,
    pub access_token: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct QuickConnectResult {
    pub authenticated: bool,
    pub secret: String,
    pub code: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ItemsResult<T> {
    #[serde(default = "Vec::new")]
    pub items: Vec<T>,
    #[serde(default)]
    pub total_record_count: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct BaseItem {
    #[allow(dead_code)] // used for navigation from v0.2.0
    pub id: String,
    pub name: String,
    #[serde(rename = "Type")]
    pub item_type: Option<String>,
    pub collection_type: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_public_info_and_version() {
        let info: PublicSystemInfo =
            serde_json::from_str(include_str!("../../tests/fixtures/public_info.json")).unwrap();
        assert_eq!(info.server_name.as_deref(), Some("Home"));
        assert_eq!(info.version_tuple(), Some((10, 10)));
    }

    #[test]
    fn parses_authentication_result() {
        let auth: AuthenticationResult =
            serde_json::from_str(include_str!("../../tests/fixtures/auth.json")).unwrap();
        assert_eq!(auth.user.name, "alice");
        assert_eq!(auth.access_token, "0123456789abcdef");
    }

    #[test]
    fn parses_user_views() {
        let views: ItemsResult<BaseItem> =
            serde_json::from_str(include_str!("../../tests/fixtures/user_views.json")).unwrap();
        assert_eq!(views.total_record_count, 2);
        assert_eq!(views.items[0].name, "Movies");
        assert_eq!(views.items[1].collection_type.as_deref(), Some("tvshows"));
    }

    #[test]
    fn parses_quick_connect() {
        let qc: QuickConnectResult = serde_json::from_str(
            r#"{"Authenticated":false,"Secret":"s3cr3t","Code":"123456","DeviceId":"d","DateAdded":"2026-01-01T00:00:00Z"}"#,
        )
        .unwrap();
        assert_eq!(qc.code, "123456");
        assert!(!qc.authenticated);
    }
}
