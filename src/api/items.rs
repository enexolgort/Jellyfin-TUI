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
}
