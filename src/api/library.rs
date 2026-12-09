//! Home screen and user actions: resume, next up, latest, search,
//! played/unplayed, favorites. (v0.4.0)
//!
//! All paths are the Jellyfin 10.9+ forms (`/UserItems/...`, `/UserPlayedItems/...`,
//! `userId` as a query parameter).

use super::Client;
use super::models::{BaseItem, ItemsResult, UserItemData};
use anyhow::{Result, bail};
use reqwest::Method;

/// `fields=` requested for every item list on the home screen and in search.
/// User data (played, favorite, resume position) is not an `ItemFields` value;
/// it is requested separately with `enableUserData=true`.
pub const ITEM_FIELDS: &str = "Overview,ChildCount";

/// Item types returned by [`Client::search`].
pub const SEARCH_ITEM_TYPES: &str = "Movie,Series,Episode,MusicAlbum,MusicArtist,Audio";

/// Item ids go into URL paths, so only accept the characters Jellyfin ids use
/// (hex GUIDs, with or without dashes).
fn validate_id(id: &str) -> Result<&str> {
    if id.is_empty() || id.len() > 64 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        bail!("invalid item id {id:?}");
    }
    Ok(id)
}

#[allow(dead_code)] // called by the home screen / item actions in the TUI
impl Client {
    /// Partially watched videos ("Continue Watching"), most recent first.
    pub async fn continue_watching(
        &self,
        user_id: &str,
        limit: u32,
    ) -> Result<ItemsResult<BaseItem>> {
        let limit = limit.to_string();
        self.execute_json(
            Method::GET,
            "UserItems/Resume",
            &[
                ("userId", user_id),
                ("limit", &limit),
                ("mediaTypes", "Video"),
                ("fields", ITEM_FIELDS),
                ("enableUserData", "true"),
                ("enableImageTypes", "Primary"),
                ("imageTypeLimit", "1"),
            ],
            None,
        )
        .await
    }

    /// The next unwatched episode of each series in progress ("Next Up").
    pub async fn next_up(&self, user_id: &str, limit: u32) -> Result<ItemsResult<BaseItem>> {
        let limit = limit.to_string();
        self.execute_json(
            Method::GET,
            "Shows/NextUp",
            &[
                ("userId", user_id),
                ("limit", &limit),
                ("fields", ITEM_FIELDS),
                ("enableUserData", "true"),
            ],
            None,
        )
        .await
    }

    /// Recently added items, optionally within one library (`parent_id`).
    /// The server answers with a bare JSON array, not an `ItemsResult`.
    pub async fn latest(
        &self,
        user_id: &str,
        parent_id: Option<&str>,
        limit: u32,
    ) -> Result<Vec<BaseItem>> {
        let limit = limit.to_string();
        let mut query = vec![
            ("userId", user_id),
            ("limit", limit.as_str()),
            ("fields", ITEM_FIELDS),
            ("enableUserData", "true"),
        ];
        if let Some(parent_id) = parent_id {
            query.push(("parentId", parent_id));
        }
        self.execute_json(Method::GET, "Items/Latest", &query, None)
            .await
    }

    /// Search movies, series, episodes and music by name, across all libraries.
    pub async fn search(
        &self,
        user_id: &str,
        term: &str,
        limit: u32,
    ) -> Result<ItemsResult<BaseItem>> {
        let limit = limit.to_string();
        self.execute_json(
            Method::GET,
            "Items",
            &[
                ("userId", user_id),
                ("searchTerm", term),
                ("recursive", "true"),
                ("includeItemTypes", SEARCH_ITEM_TYPES),
                ("limit", &limit),
                ("fields", ITEM_FIELDS),
                ("enableUserData", "true"),
            ],
            None,
        )
        .await
    }

    /// The user's favorites across all libraries, by name.
    pub async fn favorites(&self, user_id: &str, limit: u32) -> Result<ItemsResult<BaseItem>> {
        let limit = limit.to_string();
        self.execute_json(
            Method::GET,
            "Items",
            &[
                ("userId", user_id),
                ("filters", "IsFavorite"),
                ("recursive", "true"),
                ("includeItemTypes", SEARCH_ITEM_TYPES),
                ("sortBy", "SortName"),
                ("sortOrder", "Ascending"),
                ("limit", &limit),
                ("fields", ITEM_FIELDS),
                ("enableUserData", "true"),
            ],
            None,
        )
        .await
    }

    /// Mark an item played (`POST`) or unplayed (`DELETE`); returns the new user data.
    pub async fn set_played(
        &self,
        user_id: &str,
        item_id: &str,
        played: bool,
    ) -> Result<UserItemData> {
        let path = format!("UserPlayedItems/{}", validate_id(item_id)?);
        let method = if played { Method::POST } else { Method::DELETE };
        self.execute_json(method, &path, &[("userId", user_id)], None)
            .await
    }

    /// Add (`POST`) or remove (`DELETE`) an item from favorites; returns the new user data.
    pub async fn set_favorite(
        &self,
        user_id: &str,
        item_id: &str,
        favorite: bool,
    ) -> Result<UserItemData> {
        let path = format!("UserFavoriteItems/{}", validate_id(item_id)?);
        let method = if favorite {
            Method::POST
        } else {
            Method::DELETE
        };
        self.execute_json(method, &path, &[("userId", user_id)], None)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::test_server::{RecordedRequest, Route, TestServer};

    const USER: &str = "5f1c2b3a4d5e6f708192a3b4c5d6e7f8";
    const TOKEN: &str = "test-token-0123";

    async fn serve(route: Route) -> (TestServer, Client) {
        let server = TestServer::start(vec![route]).await;
        let client = Client::new(&server.url(), "device-1")
            .unwrap()
            .with_token(TOKEN);
        (server, client)
    }

    fn assert_common(req: &RecordedRequest, method: &str, path: &str) {
        assert_eq!(req.method, method);
        assert_eq!(req.path, path);
        assert_eq!(req.query_param("userId"), Some(USER));
        let auth = req.header("authorization").expect("Authorization header");
        assert!(auth.starts_with("MediaBrowser "), "{auth}");
        assert!(auth.contains(r#"Client="jellyfin-tui""#));
        assert!(auth.contains(r#"DeviceId="device-1""#));
        assert!(auth.contains(&format!(r#"Token="{TOKEN}""#)));
    }

    #[tokio::test]
    async fn continue_watching_request_and_parse() {
        let (server, client) = serve(Route::json(
            "GET",
            "/UserItems/Resume",
            include_str!("../../tests/fixtures/library_resume.json"),
        ))
        .await;
        let result = client.continue_watching(USER, 12).await.unwrap();

        let req = server.single_request();
        assert_common(&req, "GET", "/UserItems/Resume");
        assert_eq!(req.query_param("limit"), Some("12"));
        assert_eq!(req.query_param("mediaTypes"), Some("Video"));
        assert_eq!(req.query_param("fields"), Some(ITEM_FIELDS));
        assert_eq!(req.query_param("enableUserData"), Some("true"));
        assert_eq!(req.query_param("enableImageTypes"), Some("Primary"));
        assert_eq!(req.query_param("imageTypeLimit"), Some("1"));

        assert_eq!(result.total_record_count, 2);
        let episode = &result.items[0];
        assert_eq!(episode.item_type.as_deref(), Some("Episode"));
        assert_eq!(episode.series_name.as_deref(), Some("The Expanse"));
        let data = episode.user_data.as_ref().unwrap();
        assert_eq!(data.playback_position_ticks, 15_000_000_000);
        assert!(!data.played);
        assert_eq!(result.items[1].item_type.as_deref(), Some("Movie"));
    }

    #[tokio::test]
    async fn next_up_request_and_parse() {
        let (server, client) = serve(Route::json(
            "GET",
            "/Shows/NextUp",
            include_str!("../../tests/fixtures/library_nextup.json"),
        ))
        .await;
        let result = client.next_up(USER, 5).await.unwrap();

        let req = server.single_request();
        assert_common(&req, "GET", "/Shows/NextUp");
        assert_eq!(req.query_param("limit"), Some("5"));
        assert_eq!(req.query_param("fields"), Some(ITEM_FIELDS));
        assert_eq!(req.query_param("enableUserData"), Some("true"));

        assert_eq!(result.items.len(), 1);
        let ep = &result.items[0];
        assert_eq!(ep.index_number, Some(4));
        assert_eq!(ep.parent_index_number, Some(2));
        assert!(ep.overview.is_some());
    }

    #[tokio::test]
    async fn latest_request_and_parse_bare_array() {
        let (server, client) = serve(Route::json(
            "GET",
            "/Items/Latest",
            include_str!("../../tests/fixtures/library_latest.json"),
        ))
        .await;
        let items = client.latest(USER, Some("m1"), 16).await.unwrap();

        let req = server.single_request();
        assert_common(&req, "GET", "/Items/Latest");
        assert_eq!(req.query_param("parentId"), Some("m1"));
        assert_eq!(req.query_param("limit"), Some("16"));
        assert_eq!(req.query_param("fields"), Some(ITEM_FIELDS));
        assert_eq!(req.query_param("enableUserData"), Some("true"));

        assert_eq!(items.len(), 3);
        assert_eq!(items[0].name, "Dune: Part Two");
        assert_eq!(items[2].item_type.as_deref(), Some("MusicAlbum"));
    }

    #[tokio::test]
    async fn latest_without_parent_omits_parent_id() {
        let (server, client) = serve(Route::json("GET", "/Items/Latest", "[]")).await;
        let items = client.latest(USER, None, 10).await.unwrap();
        assert!(items.is_empty());
        let req = server.single_request();
        assert_common(&req, "GET", "/Items/Latest");
        assert_eq!(req.query_param("parentId"), None);
    }

    #[tokio::test]
    async fn search_request_encodes_term_and_parses() {
        let (server, client) = serve(Route::json(
            "GET",
            "/Items",
            include_str!("../../tests/fixtures/library_search.json"),
        ))
        .await;
        let term = "star & wars/éé?=#";
        let result = client.search(USER, term, 25).await.unwrap();

        let req = server.single_request();
        assert_common(&req, "GET", "/Items");
        assert_eq!(req.query_param("searchTerm"), Some(term));
        assert_eq!(req.query_param("recursive"), Some("true"));
        assert_eq!(req.query_param("includeItemTypes"), Some(SEARCH_ITEM_TYPES));
        assert_eq!(req.query_param("limit"), Some("25"));
        assert_eq!(req.query_param("fields"), Some(ITEM_FIELDS));
        assert_eq!(req.query_param("enableUserData"), Some("true"));

        assert_eq!(result.total_record_count, 3);
        let types: Vec<_> = result
            .items
            .iter()
            .map(|i| i.item_type.as_deref().unwrap())
            .collect();
        assert_eq!(types, ["Movie", "Series", "MusicArtist"]);
    }

    #[tokio::test]
    async fn set_played_and_unplayed() {
        let item = "a1b2c3d4e5f60718293a4b5c6d7e8f90";
        let path = format!("/UserPlayedItems/{item}");
        let fixture = include_str!("../../tests/fixtures/library_userdata.json");
        let server = TestServer::start(vec![
            Route::json("POST", &path, fixture),
            Route::json("DELETE", &path, fixture),
        ])
        .await;
        let client = Client::new(&server.url(), "device-1")
            .unwrap()
            .with_token(TOKEN);

        let data = client.set_played(USER, item, true).await.unwrap();
        assert!(data.played);
        assert!(data.is_favorite);
        assert_eq!(data.played_percentage, None);
        client.set_played(USER, item, false).await.unwrap();

        let reqs = server.requests();
        assert_eq!(reqs.len(), 2);
        assert_common(&reqs[0], "POST", &path);
        assert_common(&reqs[1], "DELETE", &path);
    }

    #[tokio::test]
    async fn set_favorite_and_unfavorite() {
        let item = "a1b2c3d4-e5f6-0718-293a-4b5c6d7e8f90";
        let path = format!("/UserFavoriteItems/{item}");
        let fixture = include_str!("../../tests/fixtures/library_userdata.json");
        let server = TestServer::start(vec![
            Route::json("POST", &path, fixture),
            Route::json("DELETE", &path, fixture),
        ])
        .await;
        let client = Client::new(&server.url(), "device-1")
            .unwrap()
            .with_token(TOKEN);

        assert!(
            client
                .set_favorite(USER, item, true)
                .await
                .unwrap()
                .is_favorite
        );
        client.set_favorite(USER, item, false).await.unwrap();

        let reqs = server.requests();
        assert_eq!(reqs.len(), 2);
        assert_common(&reqs[0], "POST", &path);
        assert_common(&reqs[1], "DELETE", &path);
    }

    #[tokio::test]
    async fn rejects_unsafe_item_ids_without_sending() {
        let server = TestServer::start(vec![]).await;
        let client = Client::new(&server.url(), "device-1")
            .unwrap()
            .with_token(TOKEN);
        for bad in ["", "../Users", "abc/def", "id?x=1", "a b", "%2e%2e"] {
            assert!(client.set_played(USER, bad, true).await.is_err(), "{bad}");
            assert!(client.set_favorite(USER, bad, true).await.is_err(), "{bad}");
        }
        assert!(server.requests().is_empty());
    }

    #[tokio::test]
    async fn unauthorized_maps_to_not_authorized() {
        let (server, client) = serve(Route::status("GET", "/UserItems/Resume", 401)).await;
        let err = client.continue_watching(USER, 10).await.unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("not authorized"), "{msg}");
        assert!(!msg.contains(TOKEN), "error leaks token: {msg}");
        assert_eq!(server.requests().len(), 1);

        let (_server, client) =
            serve(Route::json("POST", "/UserFavoriteItems/abc", "{}").with_status(401)).await;
        let msg = client
            .set_favorite(USER, "abc", true)
            .await
            .unwrap_err()
            .to_string();
        assert!(msg.contains("not authorized"), "{msg}");
    }

    #[tokio::test]
    async fn favorites_filters_recursively() {
        let server = TestServer::start(vec![Route::json(
            "GET",
            "/Items",
            include_str!("../../tests/fixtures/library_search.json"),
        )])
        .await;
        let client = Client::new(&server.url(), "dev").unwrap().with_token("tok");
        let result = client.favorites("u1", 100).await.unwrap();
        assert!(!result.items.is_empty());
        let req = server.single_request();
        assert_eq!(req.query_param("filters"), Some("IsFavorite"));
        assert_eq!(req.query_param("recursive"), Some("true"));
        assert_eq!(req.query_param("userId"), Some("u1"));
    }
}
