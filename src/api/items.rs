//! Browsing endpoints: paginated item lists, seasons, episodes. (v0.2.0)
//!
//! Navigation rule used by the TUI: a Series lists its seasons, a Season lists its
//! episodes, any other folder lists its children via `/Items?parentId=`.

use super::Client;
use super::models::{BaseItem, ItemsResult};
use anyhow::Result;
use reqwest::Method;
use serde::{Deserialize, Serialize};

/// Extra fields requested for every browse query. User data (played, favorite,
/// resume position) is requested with `enableUserData=true`: `UserData` is not a
/// member of Jellyfin's `ItemFields` enum.
pub const ITEM_FIELDS: &str = "Overview,ChildCount,PrimaryImageAspectRatio,Genres";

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

/// What a folder listing is sorted by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortField {
    #[default]
    Name,
    DateAdded,
    ReleaseDate,
    Rating,
    Runtime,
    LastPlayed,
}

impl SortField {
    pub const ALL: [SortField; 6] = [
        SortField::Name,
        SortField::DateAdded,
        SortField::ReleaseDate,
        SortField::Rating,
        SortField::Runtime,
        SortField::LastPlayed,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SortField::Name => "Name",
            SortField::DateAdded => "Date added",
            SortField::ReleaseDate => "Release date",
            SortField::Rating => "Rating",
            SortField::Runtime => "Runtime",
            SortField::LastPlayed => "Last played",
        }
    }

    /// Jellyfin `sortBy`; ties are broken by name.
    fn sort_by(self) -> &'static str {
        match self {
            SortField::Name => "SortName",
            SortField::DateAdded => "DateCreated,SortName",
            SortField::ReleaseDate => "PremiereDate,ProductionYear,SortName",
            SortField::Rating => "CommunityRating,SortName",
            SortField::Runtime => "Runtime,SortName",
            SortField::LastPlayed => "DatePlayed,SortName",
        }
    }

    /// Name A→Z; everything else newest / highest / longest first.
    pub fn default_descending(self) -> bool {
        self != SortField::Name
    }
}

/// Played-state filter of a folder listing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlayedFilter {
    #[default]
    All,
    Unplayed,
    Played,
}

/// How a folder listing is sorted and filtered (done by the server).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ListView {
    pub sort: SortField,
    pub descending: bool,
    pub played: PlayedFilter,
    pub favorites: bool,
    pub genre: Option<String>,
}

impl ListView {
    pub fn is_default(&self) -> bool {
        *self == ListView::default()
    }

    pub fn is_filtered(&self) -> bool {
        self.played != PlayedFilter::All || self.favorites || self.genre.is_some()
    }

    /// `Unplayed · Favorites · Rock`, or `None` without filters.
    pub fn filter_summary(&self) -> Option<String> {
        let mut parts = Vec::new();
        match self.played {
            PlayedFilter::All => {}
            PlayedFilter::Unplayed => parts.push("Unplayed"),
            PlayedFilter::Played => parts.push("Played"),
        }
        if self.favorites {
            parts.push("Favorites");
        }
        if let Some(genre) = &self.genre {
            parts.push(genre);
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    fn apply(&self, query: &mut Query) {
        query.push(("sortBy", self.sort.sort_by().to_string()));
        let order = if self.descending {
            "Descending"
        } else {
            "Ascending"
        };
        query.push(("sortOrder", order.to_string()));
        let mut filters = Vec::new();
        match self.played {
            PlayedFilter::All => {}
            PlayedFilter::Unplayed => filters.push("IsUnplayed"),
            PlayedFilter::Played => filters.push("IsPlayed"),
        }
        if self.favorites {
            filters.push("IsFavorite");
        }
        if !filters.is_empty() {
            query.push(("filters", filters.join(",")));
        }
        if let Some(genre) = &self.genre {
            // `genres` is pipe-separated, so a `|` in a name cannot be sent as is
            query.push(("genres", genre.replace('|', " ")));
        }
    }
}

/// Query for `GET /Items`: the direct children of `parent_id`, sorted and
/// filtered as `view` says.
pub fn items_query(
    user_id: &str,
    parent_id: &str,
    view: &ListView,
    start_index: u32,
    limit: u32,
) -> Query {
    let mut query = common_query(user_id);
    query.push(("parentId", parent_id.to_string()));
    paging(&mut query, start_index, limit);
    view.apply(&mut query);
    query
}

/// Query for `GET /Genres`: genres used below `parent_id`.
pub fn genres_query(user_id: &str, parent_id: &str) -> Query {
    vec![
        ("userId", user_id.to_string()),
        ("parentId", parent_id.to_string()),
        ("sortBy", "SortName".to_string()),
        ("sortOrder", "Ascending".to_string()),
    ]
}

/// Query for `GET /Genres`, a page at a time: the genres below `parent_id` as
/// items (`Genre`, or `MusicGenre` in a music library), to browse them.
pub fn genre_list_query(user_id: &str, parent_id: &str, start_index: u32, limit: u32) -> Query {
    let mut query = genres_query(user_id, parent_id);
    query.push(("enableImageTypes", "Primary".to_string()));
    query.push(("imageTypeLimit", "1".to_string()));
    paging(&mut query, start_index, limit);
    query
}

/// What a genre lists: albums (music genres), films and series (others).
pub const GENRE_ITEM_TYPES: &str = "MusicAlbum,Movie,Series";

/// A genre to browse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenreQuery {
    pub genre_id: String,
    /// Limit to one library, when browsed from it.
    pub parent_id: Option<String>,
}

/// Query for `GET /Items`: what belongs to a genre. A music genre's id only
/// matches albums and a film genre's only films and series, so one list of
/// types serves both.
pub fn genre_items_query(user_id: &str, genre: &GenreQuery, start_index: u32, limit: u32) -> Query {
    let mut query = common_query(user_id);
    query.push(("genreIds", genre.genre_id.clone()));
    query.push(("includeItemTypes", GENRE_ITEM_TYPES.to_string()));
    query.push(("recursive", "true".to_string()));
    if let Some(parent) = &genre.parent_id {
        query.push(("parentId", parent.clone()));
    }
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
        view: &ListView,
        start_index: u32,
        limit: u32,
    ) -> Result<ItemsResult<BaseItem>> {
        let query = items_query(user_id, parent_id, view, start_index, limit);
        self.execute_json(Method::GET, "Items", &borrowed(&query), None)
            .await
    }

    /// Names of the genres used below `parent_id` (a library or folder).
    pub async fn genres(&self, user_id: &str, parent_id: &str) -> Result<Vec<String>> {
        let query = genres_query(user_id, parent_id);
        let result: ItemsResult<BaseItem> = self
            .execute_json(Method::GET, "Genres", &borrowed(&query), None)
            .await?;
        Ok(result.items.into_iter().map(|g| g.name).collect())
    }

    /// A page of the genres below `parent_id`, as items to open.
    pub async fn genre_list(
        &self,
        user_id: &str,
        parent_id: &str,
        start_index: u32,
        limit: u32,
    ) -> Result<ItemsResult<BaseItem>> {
        let query = genre_list_query(user_id, parent_id, start_index, limit);
        self.execute_json(Method::GET, "Genres", &borrowed(&query), None)
            .await
    }

    /// A page of what belongs to a genre (albums, or films and series).
    pub async fn genre_items(
        &self,
        user_id: &str,
        genre: &GenreQuery,
        start_index: u32,
        limit: u32,
    ) -> Result<ItemsResult<BaseItem>> {
        let query = genre_items_query(user_id, genre, start_index, limit);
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
        let q = items_query("u1", "p1", &ListView::default(), 200, 100);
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
    fn list_view_sorts_and_filters_on_the_server() {
        let view = ListView {
            sort: SortField::DateAdded,
            descending: true,
            played: PlayedFilter::Unplayed,
            favorites: true,
            genre: Some("Sci|Fi".into()),
        };
        let q = items_query("u1", "p1", &view, 0, 100);
        assert_eq!(get(&q, "sortBy"), Some("DateCreated,SortName"));
        assert_eq!(get(&q, "sortOrder"), Some("Descending"));
        assert_eq!(get(&q, "filters"), Some("IsUnplayed,IsFavorite"));
        assert_eq!(get(&q, "genres"), Some("Sci Fi"));
        assert_eq!(
            view.filter_summary().as_deref(),
            Some("Unplayed · Favorites · Sci|Fi")
        );
        assert!(view.is_filtered() && !view.is_default());

        let played = ListView {
            played: PlayedFilter::Played,
            ..Default::default()
        };
        assert_eq!(
            get(&items_query("u", "p", &played, 0, 1), "filters"),
            Some("IsPlayed")
        );
        let plain = items_query("u", "p", &ListView::default(), 0, 1);
        assert_eq!(get(&plain, "filters"), None);
        assert_eq!(get(&plain, "genres"), None);
        assert_eq!(ListView::default().filter_summary(), None);
        for field in SortField::ALL {
            assert_eq!(field.default_descending(), field != SortField::Name);
        }
    }

    #[tokio::test]
    async fn genres_of_a_library() {
        use crate::api::test_server::{Route, TestServer};
        let server = TestServer::start(vec![Route::json(
            "GET",
            "/Genres",
            r#"{"Items":[{"Id":"g1","Name":"Action"},{"Id":"g2","Name":"Drama"}],"TotalRecordCount":2}"#,
        )])
        .await;
        let client = Client::new(&server.url(), "dev").unwrap().with_token("tok");
        assert_eq!(
            client.genres("u1", "lib1").await.unwrap(),
            ["Action", "Drama"]
        );
        let req = server.single_request();
        assert_eq!(req.query_param("parentId"), Some("lib1"));
        assert_eq!(req.query_param("userId"), Some("u1"));
    }

    #[test]
    fn genre_queries() {
        let q = genre_list_query("u1", "lib1", 100, 50);
        assert_eq!(get(&q, "parentId"), Some("lib1"));
        assert_eq!(get(&q, "startIndex"), Some("100"));
        assert_eq!(get(&q, "limit"), Some("50"));
        let in_library = GenreQuery {
            genre_id: "g1".into(),
            parent_id: Some("lib1".into()),
        };
        let q = genre_items_query("u1", &in_library, 0, 100);
        assert_eq!(get(&q, "genreIds"), Some("g1"));
        assert_eq!(get(&q, "includeItemTypes"), Some("MusicAlbum,Movie,Series"));
        assert_eq!(get(&q, "recursive"), Some("true"));
        assert_eq!(get(&q, "parentId"), Some("lib1"));
        let anywhere = GenreQuery {
            genre_id: "g2".into(),
            parent_id: None,
        };
        assert_eq!(
            get(&genre_items_query("u1", &anywhere, 0, 100), "parentId"),
            None
        );
        assert!(ITEM_FIELDS.split(',').any(|f| f == "Genres"));
    }

    #[test]
    fn genres_are_read_from_items() {
        let item: BaseItem = serde_json::from_str(
            r#"{"Id":"t1","Name":"Song","Type":"Audio","Genres":["Rock","Pop"],
                "GenreItems":[{"Name":"Rock","Id":"g1"},{"Name":"Pop","Id":"g2"},{"Name":"","Id":"g3"}]}"#,
        )
        .unwrap();
        assert_eq!(item.genres, ["Rock", "Pop"]);
        let names: Vec<_> = item.genre_links().iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["Rock", "Pop"]);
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
