//! Browsing endpoints: paginated item lists, seasons, episodes. (v0.2.0)
//!
//! Navigation rule used by the TUI: a Series lists its seasons, a Season lists its
//! episodes, any other folder lists its children via `/Items?parentId=`.

use super::Client;
use super::models::{BaseItem, ItemsResult};
use anyhow::Result;
use reqwest::Method;

/// Extra fields requested for every browse query. User data (played, favorite,
/// resume position) is requested with `enableUserData=true`: `UserData` is not a
/// member of Jellyfin's `ItemFields` enum.
pub const ITEM_FIELDS: &str = "Overview,ChildCount,PrimaryImageAspectRatio";

/// Items requested per page.
pub const PAGE_SIZE: u32 = 100;

type Query = Vec<(&'static str, String)>;

fn common_query(user_id: &str) -> Query {
    vec![
        ("userId", user_id.to_string()),
        ("fields", ITEM_FIELDS.to_string()),
        ("enableUserData", "true".to_string()),
        ("enableImageTypes", "Primary".to_string()),
        ("imageTypeLimit", "1".to_string()),
    ]
}

fn paging(query: &mut Query, start_index: u32, limit: u32) {
    query.push(("startIndex", start_index.to_string()));
    query.push(("limit", limit.to_string()));
}

/// Query for `GET /Items`: the direct children of `parent_id`, sorted by name.
pub fn items_query(user_id: &str, parent_id: &str, start_index: u32, limit: u32) -> Query {
    let mut query = common_query(user_id);
    query.push(("parentId", parent_id.to_string()));
    paging(&mut query, start_index, limit);
    query.push(("sortBy", "SortName".to_string()));
    query.push(("sortOrder", "Ascending".to_string()));
    query
}

/// Query for `GET /Shows/{seriesId}/Seasons`.
/// Tracks of an album, in disc/track order.
pub fn tracks_query(user_id: &str, album_id: &str, start_index: u32, limit: u32) -> Query {
    let mut query = common_query(user_id);
    query.push(("parentId", album_id.to_string()));
    paging(&mut query, start_index, limit);
    query.push((
        "sortBy",
        "ParentIndexNumber,IndexNumber,SortName".to_string(),
    ));
    query.push(("sortOrder", "Ascending".to_string()));
    query
}

/// Albums of an artist (artists are not the parents of their albums in Jellyfin).
pub fn artist_albums_query(user_id: &str, artist_id: &str, start_index: u32, limit: u32) -> Query {
    let mut query = common_query(user_id);
    query.push(("albumArtistIds", artist_id.to_string()));
    query.push(("includeItemTypes", "MusicAlbum".to_string()));
    query.push(("recursive", "true".to_string()));
    paging(&mut query, start_index, limit);
    query.push(("sortBy", "ProductionYear,SortName".to_string()));
    query.push(("sortOrder", "Ascending".to_string()));
    query
}

pub fn seasons_query(user_id: &str) -> Query {
    common_query(user_id)
}

/// Query for `GET /Shows/{seriesId}/Episodes` (server orders by season and episode).
pub fn episodes_query(
    user_id: &str,
    season_id: Option<&str>,
    start_index: u32,
    limit: u32,
) -> Query {
    let mut query = common_query(user_id);
    if let Some(season_id) = season_id {
        query.push(("seasonId", season_id.to_string()));
    }
    paging(&mut query, start_index, limit);
    query
}

fn borrowed(query: &Query) -> Vec<(&str, &str)> {
    query.iter().map(|(k, v)| (*k, v.as_str())).collect()
}

impl Client {
    /// One page of the children of a folder (library, collection, box set…).
    pub async fn items(
        &self,
        user_id: &str,
        parent_id: &str,
        start_index: u32,
        limit: u32,
    ) -> Result<ItemsResult<BaseItem>> {
        let query = items_query(user_id, parent_id, start_index, limit);
        self.execute_json(Method::GET, "Items", &borrowed(&query), None)
            .await
    }

    /// All seasons of a series.
    pub async fn seasons(&self, user_id: &str, series_id: &str) -> Result<ItemsResult<BaseItem>> {
        let query = seasons_query(user_id);
        let path = format!("Shows/{series_id}/Seasons");
        self.execute_json(Method::GET, &path, &borrowed(&query), None)
            .await
    }

    /// One page of the episodes of a series, optionally limited to one season.
    pub async fn episodes(
        &self,
        user_id: &str,
        series_id: &str,
        season_id: Option<&str>,
        start_index: u32,
        limit: u32,
    ) -> Result<ItemsResult<BaseItem>> {
        let query = episodes_query(user_id, season_id, start_index, limit);
        let path = format!("Shows/{series_id}/Episodes");
        self.execute_json(Method::GET, &path, &borrowed(&query), None)
            .await
    }

    pub async fn album_tracks(
        &self,
        user_id: &str,
        album_id: &str,
        start_index: u32,
        limit: u32,
    ) -> Result<ItemsResult<BaseItem>> {
        let query = tracks_query(user_id, album_id, start_index, limit);
        self.execute_json(Method::GET, "Items", &borrowed(&query), None)
            .await
    }

    pub async fn artist_albums(
        &self,
        user_id: &str,
        artist_id: &str,
        start_index: u32,
        limit: u32,
    ) -> Result<ItemsResult<BaseItem>> {
        let query = artist_albums_query(user_id, artist_id, start_index, limit);
        self.execute_json(Method::GET, "Items", &borrowed(&query), None)
            .await
    }

    /// The episode after `episode_id` in the series, across season boundaries.
    pub async fn next_episode(
        &self,
        user_id: &str,
        series_id: &str,
        episode_id: &str,
    ) -> Result<Option<BaseItem>> {
        let mut query = common_query(user_id);
        query.push(("startItemId", episode_id.to_string()));
        query.push(("limit", "2".to_string()));
        let path = format!("Shows/{series_id}/Episodes");
        let page: ItemsResult<BaseItem> = self
            .execute_json(Method::GET, &path, &borrowed(&query), None)
            .await?;
        Ok(next_after(page.items, episode_id))
    }
}

/// The item following `id` in `items` (the list starts at `id`).
fn next_after(items: Vec<BaseItem>, id: &str) -> Option<BaseItem> {
    let mut items = items.into_iter().skip_while(|i| i.id != id);
    items.next()?;
    items.next()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get<'a>(query: &'a Query, key: &str) -> Option<&'a str> {
        query
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn items_query_has_paging_sort_and_fields() {
        let q = items_query("u1", "p1", 200, 100);
        assert_eq!(get(&q, "userId"), Some("u1"));
        assert_eq!(get(&q, "parentId"), Some("p1"));
        assert_eq!(get(&q, "startIndex"), Some("200"));
        assert_eq!(get(&q, "limit"), Some("100"));
        assert_eq!(get(&q, "sortBy"), Some("SortName"));
        assert_eq!(get(&q, "sortOrder"), Some("Ascending"));
        assert_eq!(get(&q, "fields"), Some(ITEM_FIELDS));
        assert_eq!(get(&q, "enableUserData"), Some("true"));
        assert_eq!(get(&q, "imageTypeLimit"), Some("1"));
    }

    #[test]
    fn episodes_query_filters_by_season() {
        let q = episodes_query("u1", Some("s1"), 0, 100);
        assert_eq!(get(&q, "seasonId"), Some("s1"));
        assert_eq!(get(&q, "startIndex"), Some("0"));
        assert_eq!(get(&episodes_query("u1", None, 0, 1), "seasonId"), None);
        assert_eq!(get(&seasons_query("u1"), "userId"), Some("u1"));
    }

    #[test]
    fn parses_item_fixtures() {
        let movies: ItemsResult<BaseItem> =
            serde_json::from_str(include_str!("../../tests/fixtures/items_movies.json")).unwrap();
        assert_eq!(movies.total_record_count, 3);
        assert_eq!(movies.items[0].production_year, Some(1999));
        assert!(movies.items[0].user_data.as_ref().unwrap().played);
        let seasons: ItemsResult<BaseItem> =
            serde_json::from_str(include_str!("../../tests/fixtures/items_seasons.json")).unwrap();
        assert_eq!(seasons.items[0].item_type.as_deref(), Some("Season"));
        let episodes: ItemsResult<BaseItem> =
            serde_json::from_str(include_str!("../../tests/fixtures/items_episodes.json")).unwrap();
        assert_eq!(episodes.items[1].index_number, Some(2));
        assert_eq!(
            episodes.items[1].series_name.as_deref(),
            Some("Example Show")
        );
    }

    #[test]
    fn track_and_artist_queries() {
        let q = tracks_query("u", "al1", 0, 100);
        assert_eq!(get(&q, "parentId"), Some("al1"));
        assert_eq!(
            get(&q, "sortBy"),
            Some("ParentIndexNumber,IndexNumber,SortName")
        );
        let q = artist_albums_query("u", "ar1", 0, 100);
        assert_eq!(get(&q, "albumArtistIds"), Some("ar1"));
        assert_eq!(get(&q, "includeItemTypes"), Some("MusicAlbum"));
        assert_eq!(get(&q, "recursive"), Some("true"));
    }

    #[test]
    fn next_after_finds_the_following_item() {
        let item = |id: &str| BaseItem {
            id: id.into(),
            ..Default::default()
        };
        assert_eq!(next_after(vec![item("a"), item("b")], "a").unwrap().id, "b");
        assert!(next_after(vec![item("a")], "a").is_none());
        assert!(next_after(vec![item("x"), item("y")], "a").is_none());
    }

    #[tokio::test]
    async fn next_episode_queries_from_the_current_one() {
        use crate::api::test_server::{Route, TestServer};
        let server = TestServer::start(vec![Route::json(
            "GET",
            "/Shows/sr1/Episodes",
            r#"{"Items":[{"Id":"e1","Name":"One"},{"Id":"e2","Name":"Two"}],"TotalRecordCount":2}"#,
        )])
        .await;
        let client = crate::api::Client::new(&server.url(), "dev")
            .unwrap()
            .with_token("tok");
        let next = client.next_episode("u", "sr1", "e1").await.unwrap();
        assert_eq!(next.unwrap().id, "e2");
        let req = server.single_request();
        assert_eq!(req.query_param("startItemId"), Some("e1"));
        assert_eq!(req.query_param("limit"), Some("2"));
    }
}
