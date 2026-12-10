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

/// Any library item: folder, movie, series, season, episode, album, track…
/// Request extra fields with `Fields=` to fill the optional ones.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
#[allow(dead_code)] // fields are consumed progressively by the TUI, player and home screen
pub struct BaseItem {
    pub id: String,
    pub name: String,
    #[serde(rename = "Type")]
    pub item_type: Option<String>,
    pub collection_type: Option<String>,
    pub is_folder: Option<bool>,
    pub overview: Option<String>,
    pub production_year: Option<i32>,
    /// Duration in ticks (1 s = 10,000,000 ticks).
    pub run_time_ticks: Option<i64>,
    pub community_rating: Option<f32>,
    pub official_rating: Option<String>,
    pub series_id: Option<String>,
    pub series_name: Option<String>,
    pub season_id: Option<String>,
    /// Episode number (or track number).
    pub index_number: Option<i32>,
    /// Season number (or disc number).
    pub parent_index_number: Option<i32>,
    pub child_count: Option<i32>,
    pub media_type: Option<String>,
    pub user_data: Option<UserItemData>,
    /// Music: album name and album artist.
    pub album: Option<String>,
    pub album_artist: Option<String>,
    /// Track artists (music).
    pub artists: Vec<String>,
    /// Album artists with their ids (music), to open an artist.
    pub album_artists: Vec<NameIdPair>,
    /// Track artists with their ids (music).
    pub artist_items: Vec<NameIdPair>,
    /// Genre names (needs the `Genres` field).
    pub genres: Vec<String>,
    /// Genres with their ids, to open a genre.
    pub genre_items: Vec<NameIdPair>,
    /// Image type (`Primary`, `Backdrop`…) → cache tag. Needs `enableImageTypes`.
    pub image_tags: Option<std::collections::HashMap<String, String>>,
    /// Music: the album a track belongs to, and whether that album has a cover.
    pub album_id: Option<String>,
    pub album_primary_image_tag: Option<String>,
    /// Episodes and seasons: whether the series has a poster.
    pub series_primary_image_tag: Option<String>,
}

impl BaseItem {
    /// Whether the item has its own primary image (poster, cover, photo).
    pub fn has_primary_image(&self) -> bool {
        self.image_tags
            .as_ref()
            .is_some_and(|tags| tags.contains_key("Primary"))
            || self.item_type.as_deref() == Some("Photo")
    }

    /// The artist to open from this item: the album artist, else a track artist.
    pub fn artist_link(&self) -> Option<&NameIdPair> {
        self.album_artists
            .iter()
            .chain(&self.artist_items)
            .find(|a| !a.id.is_empty() && !a.name.is_empty())
    }

    /// The album this item belongs to (id, name); `None` for an album itself.
    pub fn album_link(&self) -> Option<(&str, &str)> {
        if self.item_type.as_deref() == Some("MusicAlbum") {
            return None;
        }
        let id = self.album_id.as_deref().filter(|id| !id.is_empty())?;
        Some((id, self.album.as_deref().unwrap_or("Album")))
    }

    /// The genres that can be opened (with an id and a name).
    pub fn genre_links(&self) -> Vec<&NameIdPair> {
        self.genre_items
            .iter()
            .filter(|g| !g.id.is_empty() && !g.name.is_empty())
            .collect()
    }

    /// The item whose primary image represents this one: itself, else its album
    /// (tracks rarely have their own cover), else its series (episodes, seasons).
    pub fn image_item_id(&self) -> Option<&str> {
        if self.has_primary_image() {
            Some(&self.id)
        } else if self.album_primary_image_tag.is_some() {
            self.album_id.as_deref()
        } else if self.series_primary_image_tag.is_some() {
            self.series_id.as_deref()
        } else {
            None
        }
    }
}

/// Per-user state of an item.
/// A named reference to another item (`{"Name": …, "Id": …}`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct NameIdPair {
    pub name: String,
    pub id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
#[allow(dead_code)]
pub struct UserItemData {
    pub playback_position_ticks: i64,
    pub played: bool,
    pub is_favorite: bool,
    pub unplayed_item_count: Option<i32>,
    pub played_percentage: Option<f64>,
}

/// Ticks per second in Jellyfin's time unit.
#[allow(dead_code)]
pub const TICKS_PER_SECOND: i64 = 10_000_000;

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

    #[test]
    fn image_source_falls_back_to_album_then_series() {
        let mut item = BaseItem {
            id: "t1".into(),
            album_id: Some("al1".into()),
            series_id: Some("sr1".into()),
            ..Default::default()
        };
        assert_eq!(item.image_item_id(), None);
        item.series_primary_image_tag = Some("s".into());
        assert_eq!(item.image_item_id(), Some("sr1"));
        item.album_primary_image_tag = Some("a".into());
        assert_eq!(item.image_item_id(), Some("al1"));
        item.image_tags = Some([("Primary".to_string(), "p".to_string())].into());
        assert_eq!(item.image_item_id(), Some("t1"));
    }

    #[test]
    fn artist_and_album_links() {
        let track: BaseItem = serde_json::from_str(
            r#"{"Id":"t1","Name":"Song","Type":"Audio","AlbumId":"al1","Album":"Blue",
                "AlbumArtist":"Band","AlbumArtists":[{"Name":"Band","Id":"ar1"}],
                "ArtistItems":[{"Name":"Singer","Id":"ar2"}]}"#,
        )
        .unwrap();
        assert_eq!(
            track.artist_link().map(|a| a.id.as_str()),
            Some("ar1"),
            "album artist first"
        );
        assert_eq!(track.album_link(), Some(("al1", "Blue")));
        let only_track_artist = BaseItem {
            album_artists: Vec::new(),
            ..track.clone()
        };
        assert_eq!(only_track_artist.artist_link().unwrap().name, "Singer");
        let album = BaseItem {
            item_type: Some("MusicAlbum".into()),
            ..track
        };
        assert_eq!(album.album_link(), None, "an album does not link to itself");
        assert_eq!(BaseItem::default().artist_link(), None);
    }
}
