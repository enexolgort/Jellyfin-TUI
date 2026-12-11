//! App state and its transitions. No I/O: actions and network results go in,
//! [`Effect`]s (requests for I/O) come out and are executed by the event loop.

use super::action::{Action, Button, Focus, LinkFrom, Pane};
use super::hit::HitMap;
use super::images::{ImageEntry, ImageKey, ImageSize, Images};
use super::input::Target;
use super::keymap::{Command, KeyMap};
use super::media::{MediaState, MediaTrack, Remote};
use super::menu::{Mark, Menu, MenuOutcome, MenuRow};
use super::tracks::{PickerOutcome, TrackPicker};
use crate::api::items::{GenreQuery, ListView, PAGE_SIZE, PlayedFilter, SortField};
use crate::api::models::{BaseItem, ItemsResult, NameIdPair, TICKS_PER_SECOND, UserItemData};
use crate::api::playback::TrackChoices;
use crate::config::Views;
use crate::player::{PlaybackEvent, PlaybackOutcome, PlayerControl};
use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

/// Start loading the next page when the selection is this close to the end.
pub const LOAD_AHEAD: usize = 20;
/// Rows moved per scroll-wheel step in the list.
pub const WHEEL_STEP: usize = 3;

/// Where the items of a level come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// The home screen: the sections below, then the user's libraries.
    Home,
    /// A home-screen section.
    Section(Section),
    /// Search results for `term`.
    Search { term: String },
    /// Children of a folder (`/Items?parentId=`), sorted and filtered by `view`.
    Children { parent_id: String, view: ListView },
    /// Seasons of a series (`/Shows/{id}/Seasons`).
    Seasons { series_id: String },
    /// Episodes of a season (`/Shows/{id}/Episodes?seasonId=`).
    Episodes {
        series_id: String,
        season_id: String,
    },
    /// Tracks of a music album, in disc/track order.
    Tracks { album_id: String },
    /// Albums of a music artist.
    ArtistAlbums { artist_id: String },
    /// The genres used in a library or folder (`/Genres?parentId=`).
    Genres { parent_id: String },
    /// What belongs to a genre: albums, or films and series.
    Genre(GenreQuery),
}

impl Source {
    /// Whether the endpoint is fetched page by page.
    pub fn paginated(&self) -> bool {
        matches!(
            self,
            Source::Children { .. }
                | Source::Episodes { .. }
                | Source::Tracks { .. }
                | Source::ArtistAlbums { .. }
                | Source::Genres { .. }
                | Source::Genre(_)
        )
    }

    /// Where opening `item` leads, if it is a container. `parent` is the source of the
    /// level the item is listed in (a season may lack `SeriesId`).
    pub fn for_item(item: &BaseItem, parent: &Source) -> Option<Source> {
        let kind = item.item_type.as_deref().unwrap_or_default();
        match kind {
            HOME_SECTION => Section::from_id(&item.id).map(Source::Section),
            "Series" => Some(Source::Seasons {
                series_id: item.id.clone(),
            }),
            "MusicAlbum" => Some(Source::Tracks {
                album_id: item.id.clone(),
            }),
            "MusicArtist" => Some(Source::ArtistAlbums {
                artist_id: item.id.clone(),
            }),
            // listed in a library's genres: stay in that library
            "Genre" | "MusicGenre" => Some(Source::Genre(GenreQuery {
                genre_id: item.id.clone(),
                parent_id: match parent {
                    Source::Genres { parent_id } => Some(parent_id.clone()),
                    _ => None,
                },
            })),
            "Season" => {
                let series_id = item.series_id.clone().or_else(|| match parent {
                    Source::Seasons { series_id } => Some(series_id.clone()),
                    _ => None,
                });
                Some(match series_id {
                    Some(series_id) => Source::Episodes {
                        series_id,
                        season_id: item.id.clone(),
                    },
                    None => Source::Children {
                        parent_id: item.id.clone(),
                        view: ListView::default(),
                    },
                })
            }
            _ if is_container(item) => Some(Source::Children {
                parent_id: item.id.clone(),
                view: ListView::default(),
            }),
            _ => None,
        }
    }
}

/// Folders and other items that are browsed into rather than played.
pub fn is_container(item: &BaseItem) -> bool {
    item.is_folder.unwrap_or(false)
        || matches!(
            item.item_type.as_deref(),
            Some(
                "Series"
                    | "Season"
                    | "BoxSet"
                    | "Folder"
                    | "CollectionFolder"
                    | "UserView"
                    | "Playlist"
                    | "MusicAlbum"
                    | "MusicArtist"
                    | "Genre"
                    | "MusicGenre"
            )
        )
}

/// One screen in the navigation stack.
#[derive(Debug, Clone)]
pub struct Level {
    /// Unique per load; responses for an old id are dropped.
    pub id: u64,
    pub title: String,
    pub source: Source,
    pub items: Vec<BaseItem>,
    /// Total reported by the server, once known.
    pub total: Option<u32>,
    pub selected: usize,
    /// First visible row (kept by the renderer).
    pub offset: usize,
    pub loading: bool,
    pub error: Option<String>,
    /// Select this item once a page containing it arrives (e.g. a track when
    /// opening its album).
    select_id: Option<String>,
}

impl Level {
    fn new(id: u64, title: impl Into<String>, source: Source) -> Self {
        Self {
            id,
            title: title.into(),
            source,
            items: Vec::new(),
            total: None,
            selected: 0,
            offset: 0,
            loading: false,
            error: None,
            select_id: None,
        }
    }

    /// Whether the server has items not loaded yet.
    pub fn has_more(&self) -> bool {
        match self.total {
            None => true,
            Some(total) => self.items.len() < total as usize,
        }
    }
}

/// I/O requested by the app, executed by the event loop.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// List the genres used in a folder (for the filter menu).
    FetchGenres { parent_id: String },
    /// Write the saved sort / filter choices.
    SaveViews(Views),
    /// Tell the running player what to play next without a gap (`None`: nothing).
    Preload { item: Option<Box<BaseItem>> },
    Fetch {
        level_id: u64,
        source: Source,
        start_index: u32,
        limit: u32,
    },
    /// Change per-user data of an item on the server.
    SetUserData {
        item_id: String,
        change: UserDataChange,
    },
    /// Play an item in mpv (resuming where the user left off).
    Play {
        item: Box<BaseItem>,
        /// Audio/subtitle streams chosen in the track picker; `None` = defaults.
        tracks: Option<ChosenTracks>,
    },
    /// Load the audio and subtitle streams of an item for the track picker.
    FetchTracks { item_id: String },
    /// Send a command to the running player.
    Control(PlayerControl),
    /// Look up the episode after `episode_id` (autoplay across seasons).
    NextEpisode {
        series_id: String,
        episode_id: String,
    },
    /// Load every item of `source` and play them in order (an album, a season…).
    FetchQueue { source: Source },
    /// Wait briefly, then report [`AppEvent::ImageDue`] (debounces fast scrolling).
    WaitImage { key: ImageKey },
    /// Download and decode an image.
    FetchImage { key: ImageKey },
}

/// Streams picked in the track dialog (Jellyfin stream indexes of one media source).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChosenTracks {
    pub media_source_id: Option<String>,
    pub audio: Option<i32>,
    /// `Some(-1)` turns subtitles off.
    pub subtitle: Option<i32>,
}

/// The open track picker and what it will play.
/// Which menu is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuKind {
    Sort,
    Filter,
    Genre,
    /// Which of an item's genres to open.
    GoToGenre,
}

/// An open sort / filter menu for the folder `parent_id`.
#[derive(Debug, Clone)]
pub struct MenuDialog {
    pub kind: MenuKind,
    pub menu: Menu,
    parent_id: String,
    /// The genre names behind the rows of the genre menu.
    genres: Vec<String>,
    /// The genres behind the rows of the go-to-genre menu.
    links: Vec<NameIdPair>,
}

fn sort_rows(view: &ListView) -> Vec<MenuRow> {
    let mut rows: Vec<MenuRow> = SortField::ALL
        .iter()
        .map(|f| MenuRow::new(f.label(), Mark::Radio(view.sort == *f)))
        .collect();
    rows.push(MenuRow::new("↑ Ascending", Mark::Radio(!view.descending)));
    rows.push(MenuRow::new("↓ Descending", Mark::Radio(view.descending)));
    rows
}

/// Rows of the filter menu, in the order `App::menu_outcome` expects.
fn filter_rows(view: &ListView) -> Vec<MenuRow> {
    vec![
        MenuRow::new("All items", Mark::Radio(view.played == PlayedFilter::All)),
        MenuRow::new(
            "Unplayed",
            Mark::Radio(view.played == PlayedFilter::Unplayed),
        ),
        MenuRow::new("Played", Mark::Radio(view.played == PlayedFilter::Played)),
        MenuRow::new("Favorites only", Mark::Check(view.favorites)),
        MenuRow::new(
            format!("Genre: {}", view.genre.as_deref().unwrap_or("any")),
            Mark::Submenu,
        ),
        MenuRow::new("Clear filters", Mark::None),
        MenuRow::new("Done", Mark::None),
    ]
}
const FILTER_GENRE_ROW: usize = 4;

fn genre_rows(view: &ListView, genres: &[String]) -> Vec<MenuRow> {
    std::iter::once(MenuRow::new("Any genre", Mark::Radio(view.genre.is_none())))
        .chain(
            genres
                .iter()
                .map(|g| MenuRow::new(g.clone(), Mark::Radio(view.genre.as_ref() == Some(g)))),
        )
        .collect()
}

/// `Date added ↓` / `Name ↑`.
pub fn sort_label(view: &ListView) -> String {
    let arrow = if view.descending { "↓" } else { "↑" };
    format!("{} {arrow}", view.sort.label())
}

pub struct TrackDialog {
    pub picker: TrackPicker,
    item: BaseItem,
    queue: Vec<BaseItem>,
    media_source_id: Option<String>,
}

/// What to do when the current playback ends because we stopped it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AfterStop {
    /// Stop: clear the queue.
    Halt,
    Next,
    Previous,
    /// Start `App::pending` (the user played something else).
    Replace,
}

/// Repeat mode of the queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Repeat {
    #[default]
    Off,
    /// Start the queue over when it ends.
    All,
    /// Play the same item again.
    One,
}

impl Repeat {
    fn next(self) -> Self {
        match self {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Repeat::Off => "off",
            Repeat::All => "all",
            Repeat::One => "one",
        }
    }
}

/// The saved position to resume `item` from, if any (seconds).
pub fn resume_seconds(item: &BaseItem) -> Option<f64> {
    item.user_data
        .as_ref()
        .filter(|d| !d.played && d.playback_position_ticks > 0)
        .map(|d| d.playback_position_ticks as f64 / TICKS_PER_SECOND as f64)
}

/// `item` without its resume position, so it plays from the start.
fn from_start(mut item: BaseItem) -> BaseItem {
    if let Some(data) = item.user_data.as_mut() {
        data.playback_position_ticks = 0;
    }
    item
}

/// Seconds into an item after which Previous restarts it instead of going back.
const RESTART_THRESHOLD: f64 = 5.0;

/// A list on the home screen, above the libraries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    ContinueWatching,
    NextUp,
    RecentlyAdded,
    Favorites,
}

/// `Type` of the made-up items that stand for home sections in the list.
pub const HOME_SECTION: &str = "HomeSection";

impl Section {
    pub const ALL: [Section; 4] = [
        Section::ContinueWatching,
        Section::NextUp,
        Section::RecentlyAdded,
        Section::Favorites,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Section::ContinueWatching => "Continue Watching",
            Section::NextUp => "Next Up",
            Section::RecentlyAdded => "Recently Added",
            Section::Favorites => "Favorites",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Section::ContinueWatching => "section-resume",
            Section::NextUp => "section-nextup",
            Section::RecentlyAdded => "section-latest",
            Section::Favorites => "section-favorites",
        }
    }

    fn from_id(id: &str) -> Option<Section> {
        Section::ALL.into_iter().find(|s| s.id() == id)
    }

    /// The list entry that opens this section.
    pub fn item(self) -> BaseItem {
        BaseItem {
            id: self.id().into(),
            name: self.title().into(),
            item_type: Some(HOME_SECTION.into()),
            is_folder: Some(true),
            ..Default::default()
        }
    }
}

/// The home screen list: the sections, then the libraries.
pub fn home_page(views: ItemsResult<BaseItem>) -> ItemsResult<BaseItem> {
    let mut items: Vec<BaseItem> = Section::ALL.map(Section::item).into();
    items.extend(views.items);
    ItemsResult {
        total_record_count: items.len() as u32,
        items,
    }
}

/// A key typed into the search box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextKey {
    Char(char),
    Backspace,
    /// Ctrl+W / Ctrl+Backspace: delete the last word.
    DeleteWord,
    Enter,
    Esc,
}

/// Photos open in the photo viewer instead of mpv.
pub fn is_photo(item: &BaseItem) -> bool {
    item.item_type.as_deref() == Some("Photo")
}

/// Audio plays without a window; mpv is controlled from the TUI only.
pub fn is_audio(item: &BaseItem) -> bool {
    item.media_type.as_deref() == Some("Audio") || item.item_type.as_deref() == Some("Audio")
}

/// Items of the same kind autoplay one after another.
fn queue_kind(item: &BaseItem) -> Option<&'static str> {
    if is_audio(item) {
        Some("Audio")
    } else if item.item_type.as_deref() == Some("Episode") {
        Some("Episode")
    } else {
        None
    }
}

/// `Show · S1E2 · Name`, `Track — Artist`, or the name.
pub fn display_title(item: &BaseItem) -> String {
    match item.item_type.as_deref() {
        Some("Episode") => {
            let series = item.series_name.as_deref().unwrap_or_default();
            let code = match (item.parent_index_number, item.index_number) {
                (Some(s), Some(e)) => format!(" · S{s}E{e}"),
                (None, Some(e)) => format!(" · E{e}"),
                _ => String::new(),
            };
            if series.is_empty() {
                item.name.clone()
            } else {
                format!("{series}{code} · {}", item.name)
            }
        }
        _ if is_audio(item) => match item.album_artist.as_deref() {
            Some(artist) if !artist.is_empty() => format!("{} — {artist}", item.name),
            _ => item.name.clone(),
        },
        _ => item.name.clone(),
    }
}

/// What is playing in mpv right now.
#[derive(Debug, Clone, PartialEq)]
pub struct NowPlaying {
    pub item: BaseItem,
    pub item_id: String,
    pub title: String,
    /// Seconds.
    pub position: f64,
    pub duration: Option<f64>,
    pub paused: bool,
    /// How the server streams it; `None` until the player says.
    pub method: Option<crate::api::playback::PlayMethod>,
}

/// `1:02:03` or `2:03`.
pub fn format_time(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// A played/favorite change requested by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserDataChange {
    Played(bool),
    Favorite(bool),
}

/// Results coming back from background tasks.
#[derive(Debug)]
pub enum AppEvent {
    Page {
        level_id: u64,
        start_index: u32,
        result: Result<ItemsResult<BaseItem>, String>,
    },
    UserData {
        item_id: String,
        change: UserDataChange,
        result: Result<UserItemData, String>,
    },
    Playback(PlaybackEvent),
    NextEpisode(Result<Option<Box<BaseItem>>, String>),
    Queue(Result<Vec<BaseItem>, String>),
    Tracks {
        item_id: String,
        result: Result<TrackChoices, String>,
    },
    /// A command from outside the terminal (media keys, status bar).
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))] // sent by MPRIS, Linux-only
    Remote(Remote),
    Genres {
        parent_id: String,
        result: Result<Vec<String>, String>,
    },
    /// The wait for an image is over; fetch it if it is still wanted.
    ImageDue(ImageKey),
    Image {
        key: ImageKey,
        result: Result<Box<image::DynamicImage>, String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    Info,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub kind: StatusKind,
    pub text: String,
}

pub struct App {
    /// Server address shown in the header (never contains the token).
    pub server: String,
    pub user: String,
    /// Navigation stack; never empty after [`App::start`].
    pub stack: Vec<Level>,
    pub focus: Focus,
    pub show_help: bool,
    /// First help row shown (clamped by the renderer on short screens).
    pub help_scroll: u16,
    pub status: Option<Status>,
    pub should_quit: bool,
    /// Vertical scroll of the details text.
    pub details_scroll: u16,
    /// Set while mpv is playing something.
    pub now_playing: Option<NowPlaying>,
    /// Items that play after the current one.
    pub queue: Vec<BaseItem>,
    /// Items played before the current one in this queue (for Previous).
    history: Vec<BaseItem>,
    after_stop: Option<AfterStop>,
    pending: Option<(BaseItem, Vec<BaseItem>, Option<ChosenTracks>)>,
    /// The track picker, while open (it takes all input).
    pub tracks: Option<TrackDialog>,
    /// The sort / filter menu, when open (modal).
    pub menu: Option<MenuDialog>,
    /// Saved sort and filter choices, by folder id.
    pub views: Views,
    /// The folder whose genres are being fetched.
    genres_request: Option<String>,
    /// Item (and its queue) whose tracks are being loaded for the picker.
    tracks_request: Option<(BaseItem, Vec<BaseItem>)>,
    /// Play the next item of the queue (or the next episode) when one ends.
    pub autoplay: bool,
    pub shuffle: bool,
    pub repeat: Repeat,
    /// The queue in its original order while shuffled.
    unshuffled: Option<Vec<BaseItem>>,
    /// The item mpv was told to play next without a gap (gapless music).
    preloaded: Option<String>,
    /// Pseudo-random state for shuffling (xorshift).
    rng: u64,
    /// Posters, covers and photos.
    pub images: Images,
    /// The full-screen photo viewer is open (it shows the selected item).
    pub viewer: bool,
    /// The search box is open, with what has been typed so far.
    pub search: Option<String>,
    /// Clickable regions from the last render.
    pub hits: HitMap<Target>,
    /// Visible list rows in the last render (for PageUp/PageDown).
    pub list_height: usize,
    /// The configured keys (shown on buttons and in messages).
    pub keys: KeyMap,
    next_id: u64,
}

impl App {
    pub fn new(server: impl Into<String>, user: impl Into<String>) -> Self {
        Self {
            server: server.into(),
            user: user.into(),
            stack: Vec::new(),
            focus: Focus::List,
            show_help: false,
            help_scroll: 0,
            status: None,
            should_quit: false,
            details_scroll: 0,
            now_playing: None,
            queue: Vec::new(),
            history: Vec::new(),
            after_stop: None,
            pending: None,
            autoplay: true,
            shuffle: false,
            repeat: Repeat::Off,
            unshuffled: None,
            preloaded: None,
            rng: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0x9e37_79b9_7f4a_7c15, |d| d.as_nanos() as u64)
                | 1,
            images: Images::new(None),
            viewer: false,
            search: None,
            tracks: None,
            menu: None,
            views: Views::new(),
            genres_request: None,
            tracks_request: None,
            hits: HitMap::default(),
            list_height: 10,
            keys: KeyMap::default(),
            next_id: 0,
        }
    }

    /// Open the root level (the user's libraries).
    pub fn start(&mut self) -> Vec<Effect> {
        self.stack.clear();
        self.push_level("Home", Source::Home)
    }

    pub fn level(&self) -> Option<&Level> {
        self.stack.last()
    }

    fn level_mut(&mut self) -> Option<&mut Level> {
        self.stack.last_mut()
    }

    pub fn selected_item(&self) -> Option<&BaseItem> {
        let level = self.level()?;
        level.items.get(level.selected)
    }

    /// For an album, a season or a list of songs, once all of it is loaded:
    /// `12 tracks` and the total running time in ticks (0 when unknown).
    pub fn list_summary(&self) -> Option<(String, i64)> {
        let level = self.level()?;
        if level.items.is_empty() || level.has_more() {
            return None;
        }
        let (one, many) = match &level.source {
            Source::Tracks { .. } => ("track", "tracks"),
            Source::Episodes { .. } => ("episode", "episodes"),
            Source::Children { .. } if level.items.iter().all(is_audio) => ("track", "tracks"),
            _ => return None,
        };
        let n = level.items.len();
        let ticks = level
            .items
            .iter()
            .filter_map(|i| i.run_time_ticks)
            .filter(|t| *t > 0)
            .sum();
        Some((format!("{n} {}", if n == 1 { one } else { many }), ticks))
    }

    /// Seconds until the queue runs out (the rest of the current item and
    /// everything after it); `None` without a queue, when repeating, or when a
    /// duration is unknown.
    pub fn queue_left(&self) -> Option<f64> {
        let np = self.now_playing.as_ref()?;
        if self.queue.is_empty() || self.repeat != Repeat::Off {
            return None;
        }
        let mut left = (np.duration? - np.position).max(0.0);
        for item in &self.queue {
            let ticks = item.run_time_ticks.filter(|t| *t > 0)?;
            left += ticks as f64 / TICKS_PER_SECOND as f64;
        }
        Some(left)
    }

    pub fn breadcrumb(&self) -> String {
        self.stack
            .iter()
            .map(|l| l.title.as_str())
            .collect::<Vec<_>>()
            .join(" › ")
    }

    fn info(&mut self, text: impl Into<String>) {
        self.status = Some(Status {
            kind: StatusKind::Info,
            text: text.into(),
        });
    }

    fn error(&mut self, text: impl Into<String>) {
        self.status = Some(Status {
            kind: StatusKind::Error,
            text: text.into(),
        });
    }

    fn fresh_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// `source` with the sort / filter the user saved for that folder.
    fn with_saved_view(&self, mut source: Source) -> Source {
        if let Source::Children { parent_id, view } = &mut source
            && let Some(saved) = self.views.get(parent_id)
        {
            *view = saved.clone();
        }
        source
    }

    fn push_level(&mut self, title: impl Into<String>, source: Source) -> Vec<Effect> {
        let source = self.with_saved_view(source);
        let id = self.fresh_id();
        self.stack.push(Level::new(id, title, source));
        self.focus = Focus::List;
        self.details_scroll = 0;
        self.maybe_load_more()
    }

    /// Request the next page of the current level if the selection is near the end
    /// of what is loaded and the server has more.
    fn maybe_load_more(&mut self) -> Vec<Effect> {
        let Some(level) = self.stack.last_mut() else {
            return Vec::new();
        };
        let near_end = level.selected + LOAD_AHEAD >= level.items.len();
        let first_load = level.total.is_none() && level.items.is_empty();
        let can_page = level.source.paginated() || first_load;
        if level.loading || level.error.is_some() || !level.has_more() || !near_end || !can_page {
            return Vec::new();
        }
        level.loading = true;
        let start_index = level.items.len() as u32;
        vec![Effect::Fetch {
            level_id: level.id,
            source: level.source.clone(),
            start_index,
            limit: PAGE_SIZE,
        }]
    }

    /// Apply a result from a background task.
    pub fn handle_event(&mut self, event: AppEvent) -> Vec<Effect> {
        match event {
            AppEvent::Remote(command) => self.remote(command),
            AppEvent::Genres { parent_id, result } => self.on_genres(parent_id, result),
            AppEvent::Playback(event) => {
                let effects = self.on_playback(event);
                if self.now_playing.is_none() && matches!(self.focus, Focus::Player(_)) {
                    self.focus = Focus::List; // the player bar is gone
                }
                effects
            }
            AppEvent::Tracks { item_id, result } => {
                let Some((item, queue)) =
                    self.tracks_request.take().filter(|(i, _)| i.id == item_id)
                else {
                    return Vec::new(); // superseded
                };
                match result {
                    Ok(choices) if choices.has_choice() => {
                        self.status = None;
                        self.tracks = Some(TrackDialog {
                            picker: TrackPicker::new(&choices).with_title(display_title(&item)),
                            media_source_id: choices.media_source_id.clone(),
                            item,
                            queue,
                        });
                        Vec::new()
                    }
                    Ok(_) => {
                        // one audio track, no subtitles: nothing to choose
                        self.begin(item, queue, None)
                    }
                    Err(e) => {
                        self.error(format!("Could not load the tracks: {e}"));
                        Vec::new()
                    }
                }
            }
            AppEvent::ImageDue(key) => {
                let waiting = matches!(self.images.get(&key), Some(ImageEntry::Waiting));
                if waiting && self.wanted_image().as_ref() == Some(&key) {
                    self.images.set(key.clone(), ImageEntry::Loading);
                    vec![Effect::FetchImage { key }]
                } else {
                    if waiting {
                        self.images.remove(&key); // moved on; fetch again if it comes back
                    }
                    Vec::new()
                }
            }
            AppEvent::Image { key, result } => {
                match result {
                    Ok(image) => self.images.insert_image(key, *image),
                    Err(e) => {
                        if self.viewer && self.wanted_image().as_ref() == Some(&key) {
                            self.error(format!("Could not load the photo: {e}"));
                        }
                        self.images.set(key, ImageEntry::Failed);
                    }
                }
                Vec::new()
            }
            AppEvent::NextEpisode(result) => match result {
                Ok(Some(episode)) if self.now_playing.is_none() => self.start_item(*episode, None),
                Ok(Some(_)) => Vec::new(), // the user started something else meanwhile
                Ok(None) => {
                    self.info("No more episodes");
                    Vec::new()
                }
                Err(e) => {
                    self.error(format!("Could not find the next episode: {e}"));
                    Vec::new()
                }
            },
            AppEvent::Queue(result) => match result {
                Ok(items) => {
                    let mut items = items.into_iter().filter(|i| !is_container(i));
                    match items.next() {
                        Some(first) => self.begin(first, items.collect(), None),
                        None => {
                            self.info("Nothing to play in there");
                            Vec::new()
                        }
                    }
                }
                Err(e) => {
                    self.error(format!("Could not load the items to play: {e}"));
                    Vec::new()
                }
            },
            AppEvent::UserData {
                item_id,
                change,
                result,
            } => {
                match result {
                    Ok(data) => {
                        let mut name = None;
                        // the same item can appear at several levels of the stack
                        for item in self
                            .stack
                            .iter_mut()
                            .flat_map(|l| l.items.iter_mut())
                            .filter(|i| i.id == item_id)
                        {
                            item.user_data = Some(data.clone());
                            name = Some(item.name.clone());
                        }
                        let name = name.unwrap_or_else(|| "item".into());
                        self.info(match change {
                            UserDataChange::Played(true) => format!("Marked “{name}” as played"),
                            UserDataChange::Played(false) => format!("Marked “{name}” as unplayed"),
                            UserDataChange::Favorite(true) => {
                                format!("Added “{name}” to favorites")
                            }
                            UserDataChange::Favorite(false) => {
                                format!("Removed “{name}” from favorites")
                            }
                        });
                    }
                    Err(e) => self.error(format!("Could not update: {e}")),
                }
                Vec::new()
            }
            AppEvent::Page {
                level_id,
                start_index,
                result,
            } => {
                let Some(level) = self.stack.iter_mut().find(|l| l.id == level_id) else {
                    return Vec::new(); // the user navigated away; drop it
                };
                if start_index as usize != level.items.len() {
                    return Vec::new(); // stale or duplicate page
                }
                level.loading = false;
                match result {
                    Ok(page) => {
                        let received = page.items.len();
                        level.items.extend(page.items);
                        if let Some(id) = level.select_id.take() {
                            match level.items.iter().position(|i| i.id == id) {
                                Some(index) => level.selected = index,
                                None => level.select_id = Some(id), // maybe on a later page
                            }
                        }
                        level.total = Some(if level.source.paginated() && received > 0 {
                            page.total_record_count.max(level.items.len() as u32)
                        } else {
                            // non-paginated endpoint, or an empty page: nothing more to get
                            level.items.len() as u32
                        });
                    }
                    Err(e) => {
                        level.error = Some(e.clone());
                        let msg = if e.contains("not authorized") {
                            format!(
                                "Session expired or invalid: quit ({}) and run `jellyfin-tui login`",
                                self.keys.label(Command::Quit)
                            )
                        } else {
                            format!(
                                "Error: {e} (press {} to retry)",
                                self.keys.label(Command::Refresh)
                            )
                        };
                        self.error(msg);
                        return Vec::new();
                    }
                }
                let is_current = self.level().is_some_and(|l| l.id == level_id);
                if is_current {
                    self.maybe_load_more()
                } else {
                    Vec::new()
                }
            }
        }
    }

    /// The single place where every action is handled.
    pub fn handle_action(&mut self, action: Action) -> Vec<Effect> {
        if self.show_help {
            let scroll = &mut self.help_scroll;
            match action {
                Action::Help | Action::Back => self.show_help = false,
                Action::Quit => self.should_quit = true,
                Action::Up => *scroll = scroll.saturating_sub(1),
                Action::Down => *scroll = scroll.saturating_add(1),
                Action::ScrollUp(_) => *scroll = scroll.saturating_sub(WHEEL_STEP as u16),
                Action::ScrollDown(_) => *scroll = scroll.saturating_add(WHEEL_STEP as u16),
                Action::PageUp => *scroll = scroll.saturating_sub(10),
                Action::PageDown => *scroll = scroll.saturating_add(10),
                Action::Home => *scroll = 0,
                Action::End => *scroll = u16::MAX,
                _ => {}
            }
            return Vec::new();
        }
        if self.viewer {
            return self.viewer_action(action);
        }
        match action {
            Action::Quit => {
                self.should_quit = true;
                Vec::new()
            }
            Action::Help => {
                self.show_help = true;
                self.help_scroll = 0;
                Vec::new()
            }
            Action::Back => self.back(),
            Action::Open => self.open(),
            Action::Activate => match self.focus {
                Focus::List => self.open(),
                Focus::Button(b) if self.visible_buttons().contains(&b) => {
                    self.handle_action(b.action())
                }
                Focus::Button(_) => {
                    self.focus = Focus::List;
                    self.open()
                }
                Focus::Player(b) => self.handle_action(b.action()),
            },
            Action::Up => self.move_by(-1),
            Action::Down => self.move_by(1),
            Action::PageUp => self.move_by(-(self.list_height.max(1) as isize)),
            Action::PageDown => self.move_by(self.list_height.max(1) as isize),
            Action::Home => self.move_to(0),
            Action::End => self.move_to(usize::MAX),
            Action::FocusNext => self.cycle_focus(1),
            Action::FocusPrev => self.cycle_focus(-1),
            Action::FocusList => {
                self.focus = Focus::List;
                Vec::new()
            }
            Action::Select(i) => {
                self.focus = Focus::List;
                self.move_to(i)
            }
            Action::OpenRow(i) => {
                self.focus = Focus::List;
                let mut effects = self.move_to(i);
                effects.extend(self.open());
                effects
            }
            Action::Press(b) => {
                self.focus = Focus::Button(b);
                self.handle_action(b.action())
            }
            Action::PressPlayer(b) => {
                self.focus = Focus::Player(b);
                self.handle_action(b.action())
            }
            Action::PressViewer(_) => Vec::new(), // only drawn while the viewer is open
            Action::ChooseTracks => self.choose_tracks(),
            Action::PlayFromStart => self.play_with(true),
            Action::GoToArtist(from) => self.go_to_artist(from),
            Action::GoToAlbum(from) => self.go_to_album(from),
            Action::BrowseGenres => self.browse_genres(),
            Action::GoToGenre(from, index) => self.go_to_genre(from, index),
            Action::SortMenu => self.open_menu(MenuKind::Sort),
            Action::FilterMenu => self.open_menu(MenuKind::Filter),
            Action::ToggleShuffle => {
                self.set_shuffle(!self.shuffle);
                let state = if self.shuffle { "on" } else { "off" };
                self.info(format!("Shuffle {state}"));
                Vec::new()
            }
            Action::CycleRepeat => {
                self.repeat = self.repeat.next();
                self.info(format!("Repeat: {}", self.repeat.label()));
                Vec::new()
            }
            Action::Search => {
                self.search = Some(String::new());
                self.status = None;
                Vec::new()
            }
            Action::TogglePause => self.control(PlayerControl::TogglePause),
            Action::SeekBy(seconds) => self.control(PlayerControl::Seek {
                seconds: seconds as f64,
                relative: true,
            }),
            Action::SeekToPermille(p) => {
                match self.now_playing.as_ref().and_then(|np| np.duration) {
                    Some(d) => self.control(PlayerControl::Seek {
                        seconds: d * f64::from(p.min(1000)) / 1000.0,
                        relative: false,
                    }),
                    None => Vec::new(),
                }
            }
            Action::Stop => self.stop_with(AfterStop::Halt),
            Action::Next if self.preloaded.is_some() => {
                // the next item is already queued in mpv: switch without restarting it
                self.after_stop = Some(AfterStop::Next);
                vec![Effect::Control(PlayerControl::SkipToNext)]
            }
            Action::Next => self.stop_with(AfterStop::Next),
            Action::Previous => {
                let position = self.now_playing.as_ref().map_or(0.0, |np| np.position);
                if position > RESTART_THRESHOLD || self.history.is_empty() {
                    self.control(PlayerControl::Seek {
                        seconds: 0.0,
                        relative: false,
                    })
                } else {
                    self.stop_with(AfterStop::Previous)
                }
            }
            Action::ScrollUp(Pane::List) => self.move_by(-(WHEEL_STEP as isize)),
            Action::ScrollDown(Pane::List) => self.move_by(WHEEL_STEP as isize),
            Action::ScrollUp(Pane::Details) => {
                self.details_scroll = self.details_scroll.saturating_sub(1);
                Vec::new()
            }
            Action::ScrollDown(Pane::Details) => {
                self.details_scroll = self.details_scroll.saturating_add(1);
                Vec::new()
            }
            Action::Refresh => self.refresh(),
            // Library actions: each routes through one method, so wiring a backend
            // later only changes that method.
            Action::Play => self.play(),
            Action::TogglePlayed => self.toggle_played(),
            Action::ToggleFavorite => self.toggle_favorite(),
        }
    }

    // --- library actions (backends arrive in later milestones) -----------------

    /// Play the selected item in mpv (resuming). Items of the same kind listed after it
    /// (album tracks, episodes) are queued. Playing a container plays all of it.
    /// Photos open in the photo viewer.
    fn play(&mut self) -> Vec<Effect> {
        self.play_with(false)
    }

    /// Like [`App::play`]; `restart` ignores the resume position.
    fn play_with(&mut self, restart: bool) -> Vec<Effect> {
        let Some(item) = self.selected_item().cloned() else {
            self.info("Nothing selected");
            return Vec::new();
        };
        if is_photo(&item) {
            if self.images.enabled() {
                self.viewer = true;
                self.status = None;
            } else {
                self.info("Images are turned off (images = false in the config)");
            }
            return Vec::new();
        }
        if is_container(&item) {
            let parent = self.level().map(|l| l.source.clone());
            let source = parent.and_then(|p| Source::for_item(&item, &p));
            let playable = matches!(
                (&source, item.item_type.as_deref()),
                (Some(Source::Tracks { .. } | Source::Episodes { .. }), _)
                    | (Some(Source::Children { .. }), Some("Playlist"))
            );
            return match source {
                Some(source) if playable => {
                    self.info(format!("Loading “{}”…", item.name));
                    let source = self.with_saved_view(source);
                    vec![Effect::FetchQueue { source }]
                }
                _ => {
                    self.info("Open it (Enter) and choose something to play");
                    Vec::new()
                }
            };
        }
        let queue = self.queue_after(&item);
        let item = if restart { from_start(item) } else { item };
        self.begin(item, queue, None)
    }

    /// The action-bar buttons for the selected item ("From start" only when resumable).
    pub fn visible_buttons(&self) -> Vec<Button> {
        let resumable = self.selected_item().and_then(resume_seconds).is_some();
        Button::ALL
            .into_iter()
            .filter(|b| *b != Button::FromStart || resumable)
            .collect()
    }

    fn next_random(&mut self) -> u64 {
        // xorshift64
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        x
    }

    fn shuffle_queue(&mut self) {
        for i in (1..self.queue.len()).rev() {
            let j = (self.next_random() % (i as u64 + 1)) as usize;
            self.queue.swap(i, j);
        }
    }

    /// Turn shuffle on (shuffling what is queued) or off (restoring the order).
    fn set_shuffle(&mut self, on: bool) {
        self.shuffle = on;
        if on {
            self.unshuffled = Some(self.queue.clone());
            self.shuffle_queue();
        } else if let Some(original) = self.unshuffled.take() {
            let remaining: std::collections::HashSet<String> =
                self.queue.iter().map(|i| i.id.clone()).collect();
            self.queue = original
                .into_iter()
                .filter(|i| remaining.contains(&i.id))
                .collect();
        }
    }

    /// Items of the same kind listed after `item` that should play after it.
    fn queue_after(&self, item: &BaseItem) -> Vec<BaseItem> {
        match (queue_kind(item), self.level()) {
            (Some(kind), Some(level)) => {
                // In an album or a season the whole list belongs together; in mixed lists
                // (home sections, search, favorites) only the same series / album does.
                let whole_list = matches!(
                    level.source,
                    Source::Tracks { .. } | Source::Episodes { .. }
                );
                level
                    .items
                    .iter()
                    .skip(level.selected + 1)
                    .filter(|i| !is_container(i) && queue_kind(i) == Some(kind))
                    .filter(|i| {
                        whole_list
                            || match kind {
                                "Episode" => i.series_id == item.series_id,
                                _ => i.album_id.is_some() && i.album_id == item.album_id,
                            }
                    })
                    .cloned()
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    /// Start a new queue: `item` now, then `queue`. Replaces what is playing.
    fn begin(
        &mut self,
        item: BaseItem,
        queue: Vec<BaseItem>,
        tracks: Option<ChosenTracks>,
    ) -> Vec<Effect> {
        if self.now_playing.is_some() {
            self.pending = Some((item, queue, tracks));
            return self.stop_with(AfterStop::Replace);
        }
        self.history.clear();
        self.queue = queue;
        if self.shuffle {
            self.set_shuffle(true);
        }
        self.start_item(item, tracks)
    }

    /// Launch `item` in the player.
    fn start_item(&mut self, item: BaseItem, tracks: Option<ChosenTracks>) -> Vec<Effect> {
        let resume = item
            .user_data
            .as_ref()
            .filter(|d| !d.played)
            .map_or(0, |d| d.playback_position_ticks);
        let title = display_title(&item);
        self.preloaded = None; // a new player has nothing queued
        self.info(if resume > 0 {
            format!(
                "Resuming “{title}” at {}…",
                format_time(resume as f64 / TICKS_PER_SECOND as f64)
            )
        } else {
            format!("Starting “{title}”…")
        });
        self.now_playing = Some(NowPlaying {
            item_id: item.id.clone(),
            title,
            position: resume as f64 / TICKS_PER_SECOND as f64,
            duration: item
                .run_time_ticks
                .map(|t| t as f64 / TICKS_PER_SECOND as f64),
            paused: false,
            method: None,
            item: item.clone(),
        });
        vec![Effect::Play {
            item: Box::new(item),
            tracks,
        }]
    }

    /// Send a command to the player, if something plays.
    fn control(&mut self, control: PlayerControl) -> Vec<Effect> {
        if self.now_playing.is_none() {
            self.info("Nothing is playing");
            return Vec::new();
        }
        vec![Effect::Control(control)]
    }

    /// Playback as other apps should see it.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))] // MPRIS is Linux-only
    pub fn media_state(&self) -> MediaState {
        let track = self.now_playing.as_ref().map(|np| {
            let item = &np.item;
            let audio = is_audio(item);
            let artists = if audio {
                if item.artists.is_empty() {
                    item.album_artist.iter().cloned().collect()
                } else {
                    item.artists.clone()
                }
            } else {
                item.series_name.iter().cloned().collect()
            };
            MediaTrack {
                item_id: np.item_id.clone(),
                title: if audio {
                    item.name.clone()
                } else {
                    display_title(item)
                },
                artists,
                album: if audio { item.album.clone() } else { None },
                album_artists: if audio {
                    item.album_artist.iter().cloned().collect()
                } else {
                    Vec::new()
                },
                track_number: if audio { item.index_number } else { None },
                duration: np.duration,
                art_item_id: item.image_item_id().map(str::to_string),
            }
        });
        MediaState {
            paused: self.now_playing.as_ref().is_some_and(|np| np.paused),
            position: self.now_playing.as_ref().map_or(0.0, |np| np.position),
            track,
            shuffle: self.shuffle,
            repeat: self.repeat,
        }
    }

    /// Apply a command from outside the terminal.
    pub fn remote(&mut self, command: Remote) -> Vec<Effect> {
        match command {
            Remote::Shuffle(on) => {
                if on != self.shuffle {
                    self.set_shuffle(on);
                }
                Vec::new()
            }
            Remote::Repeat(repeat) => {
                self.repeat = repeat;
                Vec::new()
            }
            // nothing playing: keys from outside are not worth an error message
            _ if self.now_playing.is_none() => Vec::new(),
            Remote::Play => self.control(PlayerControl::SetPause(false)),
            Remote::Pause => self.control(PlayerControl::SetPause(true)),
            Remote::PlayPause => self.handle_action(Action::TogglePause),
            Remote::Stop => self.handle_action(Action::Stop),
            Remote::Next => self.handle_action(Action::Next),
            Remote::Previous => self.handle_action(Action::Previous),
            Remote::SeekBy(seconds) => self.control(PlayerControl::Seek {
                seconds,
                relative: true,
            }),
            Remote::SeekTo { item_id, seconds } => {
                let current = self
                    .now_playing
                    .as_ref()
                    .is_some_and(|np| np.item_id == item_id);
                if current {
                    self.control(PlayerControl::Seek {
                        seconds: seconds.max(0.0),
                        relative: false,
                    })
                } else {
                    Vec::new()
                }
            }
        }
    }

    /// Stop the player; `after` decides what happens when it has stopped.
    fn stop_with(&mut self, after: AfterStop) -> Vec<Effect> {
        if self.now_playing.is_none() {
            self.info("Nothing is playing");
            return Vec::new();
        }
        self.after_stop = Some(after);
        vec![Effect::Control(PlayerControl::Stop)]
    }

    fn on_playback(&mut self, event: PlaybackEvent) -> Vec<Effect> {
        match event {
            PlaybackEvent::Starting { method, .. } => {
                if let Some(np) = &mut self.now_playing {
                    np.method = Some(method);
                }
            }
            PlaybackEvent::Started { duration } => {
                if let Some(np) = &mut self.now_playing {
                    np.duration = duration.or(np.duration);
                }
                self.status = None; // the player bar takes over
            }
            PlaybackEvent::Position {
                position,
                duration,
                paused,
            } => {
                if let Some(np) = &mut self.now_playing {
                    np.position = position;
                    np.duration = duration.or(np.duration);
                    np.paused = paused;
                }
            }
            PlaybackEvent::Paused(paused) => {
                if let Some(np) = &mut self.now_playing {
                    np.paused = paused;
                }
            }
            PlaybackEvent::Seeked { position } => {
                if let Some(np) = &mut self.now_playing {
                    np.position = position;
                }
            }
            PlaybackEvent::Warning(w) => self.error(format!("Playback: {w}")),
            PlaybackEvent::Finished(outcome) => return self.on_playback_finished(outcome),
            PlaybackEvent::Advanced {
                finished,
                next_item_id,
            } => return self.on_advanced(finished, next_item_id),
            PlaybackEvent::Failed(e) => {
                let title = self.now_playing.take().map(|np| np.title);
                self.error(format!(
                    "Playback of “{}” failed: {e}",
                    title.as_deref().unwrap_or("item")
                ));
                // Something the user asked for still starts; a queue does not run on.
                if self.after_stop.take() == Some(AfterStop::Replace)
                    && let Some((item, queue, tracks)) = self.pending.take()
                {
                    return self.begin(item, queue, tracks);
                }
                self.queue.clear();
            }
        }
        Vec::new()
    }

    /// Bookkeeping when an item ends: user data, status line. Returns the item.
    fn record_finished(&mut self, outcome: &PlaybackOutcome) -> Option<BaseItem> {
        let finished = self.now_playing.take();
        let title = finished
            .as_ref()
            .map_or_else(|| "item".to_string(), |np| np.title.clone());
        // Mirror what the server now knows, without refetching.
        for item in self
            .stack
            .iter_mut()
            .flat_map(|l| l.items.iter_mut())
            .filter(|i| i.id == outcome.item_id)
        {
            let data = item.user_data.get_or_insert_with(Default::default);
            if outcome.reached_end {
                data.played = true;
                data.playback_position_ticks = 0;
            } else {
                data.playback_position_ticks = outcome.position_ticks;
            }
        }
        if let Some(e) = &outcome.error {
            self.error(format!("Playback of “{title}” failed: {e}"));
        } else if !outcome.stopped_reported {
            self.error(format!(
                "Stopped “{title}”, but could not save the position on the server"
            ));
        } else if outcome.reached_end {
            self.info(format!("Finished “{title}”"));
        } else {
            let at = format_time(outcome.position_ticks as f64 / TICKS_PER_SECOND as f64);
            self.info(format!("Stopped “{title}” at {at}"));
        }

        finished.map(|np| np.item)
    }

    /// mpv moved on to the preloaded item by itself (gapless) or after Next.
    fn on_advanced(&mut self, finished: PlaybackOutcome, next_item_id: String) -> Vec<Effect> {
        let expected = self.preloaded.take();
        self.after_stop = None; // a pending Next is done
        let item = self.record_finished(&finished);
        let effects = self.advance(item);
        match effects.as_slice() {
            // the item the queue says comes next is the one mpv plays: just follow it
            [Effect::Play { item, .. }]
                if expected.as_deref() == Some(next_item_id.as_str())
                    && item.id == next_item_id =>
            {
                Vec::new()
            }
            _ => {
                self.error("The play queue got out of step; stopping");
                self.stop_with(AfterStop::Halt)
            }
        }
    }

    /// The item a link refers to, if it has what `has` needs.
    fn link_item(&self, from: Option<LinkFrom>, has: fn(&BaseItem) -> bool) -> Option<BaseItem> {
        let selected = self.selected_item().filter(|i| has(i)).cloned();
        let playing = self
            .now_playing
            .as_ref()
            .map(|np| np.item.clone())
            .filter(has);
        match from {
            Some(LinkFrom::Selected) => selected,
            Some(LinkFrom::Playing) => playing,
            None if matches!(self.focus, Focus::Player(_)) => playing.or(selected),
            None => selected.or(playing),
        }
    }

    /// Open the albums of an item's artist.
    fn go_to_artist(&mut self, from: Option<LinkFrom>) -> Vec<Effect> {
        let Some(item) = self.link_item(from, |i| i.artist_link().is_some()) else {
            self.info("No artist to go to");
            return Vec::new();
        };
        let Some(artist) = item.artist_link().cloned() else {
            return Vec::new();
        };
        let source = Source::ArtistAlbums {
            artist_id: artist.id,
        };
        if self.level().is_some_and(|l| l.source == source) {
            self.focus = Focus::List; // already there
            return Vec::new();
        }
        self.viewer = false;
        self.push_level(artist.name, source)
    }

    /// Open an item's album, with the item (a track) selected.
    fn go_to_album(&mut self, from: Option<LinkFrom>) -> Vec<Effect> {
        let Some(item) = self.link_item(from, |i| i.album_link().is_some()) else {
            self.info("No album to go to");
            return Vec::new();
        };
        let Some((album_id, name)) = item.album_link() else {
            return Vec::new();
        };
        let source = Source::Tracks {
            album_id: album_id.to_string(),
        };
        let name = name.to_string();
        self.viewer = false;
        if let Some(level) = self.stack.last_mut().filter(|l| l.source == source) {
            // already in the album: just select the track
            if let Some(index) = level.items.iter().position(|i| i.id == item.id) {
                level.selected = index;
                self.details_scroll = 0;
            }
            self.focus = Focus::List;
            return Vec::new();
        }
        let effects = self.push_level(name, source);
        if let Some(level) = self.stack.last_mut() {
            level.select_id = Some(item.id);
        }
        effects
    }

    /// List the genres of the library shown, or of the library selected on
    /// the home screen.
    fn browse_genres(&mut self) -> Vec<Effect> {
        let Some(level) = self.level() else {
            return Vec::new();
        };
        let target = match &level.source {
            Source::Children { parent_id, .. } => Some((parent_id.clone(), level.title.clone())),
            Source::Genres { .. } => {
                self.focus = Focus::List; // already there
                return Vec::new();
            }
            _ => self
                .selected_item()
                .filter(|i| {
                    matches!(
                        i.item_type.as_deref(),
                        Some("CollectionFolder" | "UserView" | "Folder")
                    )
                })
                .map(|i| (i.id.clone(), i.name.clone())),
        };
        let Some((parent_id, name)) = target else {
            self.info("Genres are listed per library: open or select one");
            return Vec::new();
        };
        self.viewer = false;
        self.push_level(format!("{name} genres"), Source::Genres { parent_id })
    }

    /// Open a genre of an item: `index` says which, else the only one, else a
    /// menu to choose.
    fn go_to_genre(&mut self, from: Option<LinkFrom>, index: Option<usize>) -> Vec<Effect> {
        let Some(item) = self.link_item(from, |i| !i.genre_links().is_empty()) else {
            self.info("No genre to go to");
            return Vec::new();
        };
        let genres: Vec<NameIdPair> = item.genre_links().into_iter().cloned().collect();
        let chosen = match index {
            Some(i) => genres.get(i).cloned(),
            None if genres.len() == 1 => genres.first().cloned(),
            None => {
                let rows = genres
                    .iter()
                    .map(|g| MenuRow::new(g.name.clone(), Mark::None))
                    .collect();
                self.menu = Some(MenuDialog {
                    kind: MenuKind::GoToGenre,
                    menu: Menu::new("Go to genre", rows),
                    parent_id: String::new(),
                    genres: Vec::new(),
                    links: genres,
                });
                return Vec::new();
            }
        };
        chosen.map_or_else(Vec::new, |g| self.open_genre(g))
    }

    fn open_genre(&mut self, genre: NameIdPair) -> Vec<Effect> {
        let source = Source::Genre(GenreQuery {
            genre_id: genre.id,
            parent_id: None,
        });
        if self.level().is_some_and(|l| l.source == source) {
            self.focus = Focus::List; // already there
            return Vec::new();
        }
        self.viewer = false;
        self.push_level(genre.name, source)
    }

    /// The folder shown, if its listing can be sorted and filtered.
    fn sortable(&self) -> Option<(String, ListView)> {
        match &self.level()?.source {
            Source::Children { parent_id, view } => Some((parent_id.clone(), view.clone())),
            _ => None,
        }
    }

    /// The sort / filter of the list shown, if it has one.
    pub fn list_view(&self) -> Option<ListView> {
        self.sortable().map(|(_, view)| view)
    }

    fn open_menu(&mut self, kind: MenuKind) -> Vec<Effect> {
        let Some((parent_id, view)) = self.sortable() else {
            self.info("Sorting and filters work in libraries and folders");
            return Vec::new();
        };
        let menu = match kind {
            MenuKind::Sort => {
                let current = SortField::ALL.iter().position(|f| *f == view.sort);
                Menu::new("Sort by", sort_rows(&view)).with_selected(current.unwrap_or(0))
            }
            _ => Menu::new("Filter", filter_rows(&view)),
        };
        self.menu = Some(MenuDialog {
            kind,
            menu,
            parent_id,
            genres: Vec::new(),
            links: Vec::new(),
        });
        Vec::new()
    }

    /// A key while a menu is open (menus are modal).
    pub fn menu_key(&mut self, key: ratatui::crossterm::event::KeyEvent) -> Vec<Effect> {
        let outcome = self.menu.as_mut().and_then(|d| d.menu.handle_key(key));
        self.menu_outcome(outcome)
    }

    /// A mouse event while a menu is open: clicks outside close it.
    pub fn menu_mouse(&mut self, event: MouseEvent) -> Vec<Effect> {
        let Some(dialog) = self.menu.as_mut() else {
            return Vec::new();
        };
        let outcome = match event.kind {
            MouseEventKind::Down(MouseButton::Left) => dialog.menu.click(event.column, event.row),
            MouseEventKind::ScrollUp => {
                dialog.menu.scroll(false);
                None
            }
            MouseEventKind::ScrollDown => {
                dialog.menu.scroll(true);
                None
            }
            _ => None,
        };
        self.menu_outcome(outcome)
    }

    fn menu_outcome(&mut self, outcome: Option<MenuOutcome>) -> Vec<Effect> {
        // only a choice or a close changes anything (moving the selection does not)
        let Some(outcome) = outcome else {
            return Vec::new();
        };
        let Some(mut dialog) = self.menu.take() else {
            return Vec::new();
        };
        if dialog.kind == MenuKind::GoToGenre {
            return match outcome {
                MenuOutcome::Chosen(i) => match dialog.links.get(i).cloned() {
                    Some(genre) => self.open_genre(genre),
                    None => Vec::new(),
                },
                MenuOutcome::Close => Vec::new(),
            };
        }
        let Some((parent_id, mut view)) = self.sortable().filter(|(p, _)| *p == dialog.parent_id)
        else {
            return Vec::new(); // the list changed under the menu
        };
        match (dialog.kind, outcome) {
            (MenuKind::Genre, MenuOutcome::Close) => {
                self.reopen_filter(dialog, &view);
                Vec::new()
            }
            (_, MenuOutcome::Close) => Vec::new(),
            (MenuKind::Sort, MenuOutcome::Chosen(i)) => {
                match SortField::ALL.get(i) {
                    // the same field again flips the order
                    Some(field) if *field == view.sort => view.descending = !view.descending,
                    Some(field) => {
                        view.sort = *field;
                        view.descending = field.default_descending();
                    }
                    None => view.descending = i > SortField::ALL.len(),
                }
                self.set_view(parent_id, view)
            }
            (MenuKind::Filter, MenuOutcome::Chosen(i)) => {
                match i {
                    0 => view.played = PlayedFilter::All,
                    1 => view.played = PlayedFilter::Unplayed,
                    2 => view.played = PlayedFilter::Played,
                    3 => view.favorites = !view.favorites,
                    FILTER_GENRE_ROW => {
                        self.menu = Some(dialog);
                        self.genres_request = Some(parent_id.clone());
                        self.info("Loading genres…");
                        return vec![Effect::FetchGenres { parent_id }];
                    }
                    5 => {
                        view = ListView {
                            sort: view.sort,
                            descending: view.descending,
                            ..Default::default()
                        }
                    }
                    _ => return Vec::new(), // Done
                }
                // the filter menu stays open so filters can be combined
                dialog.menu.set_rows(filter_rows(&view));
                self.menu = Some(dialog);
                self.set_view(parent_id, view)
            }
            (MenuKind::Genre, MenuOutcome::Chosen(i)) => {
                view.genre = i.checked_sub(1).and_then(|g| dialog.genres.get(g).cloned());
                self.reopen_filter(dialog, &view);
                self.set_view(parent_id, view)
            }
            (MenuKind::GoToGenre, MenuOutcome::Chosen(_)) => Vec::new(), // handled above
        }
    }

    /// Back from the genre menu to the filter menu.
    fn reopen_filter(&mut self, dialog: MenuDialog, view: &ListView) {
        self.menu = Some(MenuDialog {
            kind: MenuKind::Filter,
            menu: Menu::new("Filter", filter_rows(view)).with_selected(FILTER_GENRE_ROW),
            genres: Vec::new(),
            ..dialog
        });
    }

    fn on_genres(&mut self, parent_id: String, result: Result<Vec<String>, String>) -> Vec<Effect> {
        if self.genres_request.as_deref() != Some(parent_id.as_str()) {
            return Vec::new();
        }
        self.genres_request = None;
        let open = self
            .menu
            .as_ref()
            .is_some_and(|d| d.kind == MenuKind::Filter && d.parent_id == parent_id);
        let view = self
            .sortable()
            .filter(|(p, _)| *p == parent_id)
            .map(|(_, v)| v);
        let (true, Some(view)) = (open, view) else {
            return Vec::new(); // the menu was closed meanwhile
        };
        match result {
            Ok(genres) if genres.is_empty() => self.info("No genres in this library"),
            Ok(genres) => {
                self.status = None;
                let current = view
                    .genre
                    .as_ref()
                    .and_then(|g| genres.iter().position(|x| x == g))
                    .map_or(0, |i| i + 1);
                self.menu = Some(MenuDialog {
                    kind: MenuKind::Genre,
                    menu: Menu::new("Genre", genre_rows(&view, &genres)).with_selected(current),
                    parent_id,
                    genres,
                    links: Vec::new(),
                });
            }
            Err(e) => self.error(format!("Could not load the genres: {e}")),
        }
        Vec::new()
    }

    /// Show the current folder with `view`, and remember it for that folder.
    fn set_view(&mut self, parent_id: String, view: ListView) -> Vec<Effect> {
        let Some(level) = self.level_mut() else {
            return Vec::new();
        };
        match &mut level.source {
            Source::Children { view: current, .. } if *current != view => *current = view.clone(),
            _ => return Vec::new(), // nothing changed
        }
        if view.is_default() {
            self.views.remove(&parent_id);
        } else {
            self.views.insert(parent_id, view.clone());
        }
        let mut effects = self.refresh();
        let filters = view
            .filter_summary()
            .map_or_else(|| "no filters".to_string(), |f| format!("filter: {f}"));
        self.info(format!("Sorted by {} · {filters}", sort_label(&view)));
        effects.push(Effect::SaveViews(self.views.clone()));
        effects
    }

    /// What plays after the current item if it ends by itself, when mpv can
    /// play it without a gap (music only). Mirrors [`App::advance`].
    fn upcoming(&self) -> Option<BaseItem> {
        let np = self.now_playing.as_ref()?;
        if !is_audio(&np.item)
            || self.pending.is_some()
            || self.repeat == Repeat::One
            || !(self.autoplay || self.repeat == Repeat::All)
        {
            return None;
        }
        let next = match self.queue.first() {
            Some(next) => next.clone(),
            // repeat all starts over; unpredictable when it reshuffles
            None if self.repeat == Repeat::All && !self.shuffle && !self.history.is_empty() => {
                from_start(self.history[0].clone())
            }
            None => return None,
        };
        is_audio(&next).then_some(next)
    }

    /// Keep mpv's preloaded next item in line with the queue (call after every update).
    pub fn preload_effects(&mut self) -> Vec<Effect> {
        if self.now_playing.is_none() {
            self.preloaded = None;
            return Vec::new();
        }
        if self.after_stop.is_some() {
            return Vec::new(); // stopping or skipping: leave mpv's playlist alone
        }
        let next = self.upcoming();
        let id = next.as_ref().map(|i| i.id.clone());
        if id == self.preloaded {
            return Vec::new();
        }
        self.preloaded = id;
        vec![Effect::Preload {
            item: next.map(|i| Box::new(from_start(i))),
        }]
    }

    fn on_playback_finished(&mut self, outcome: PlaybackOutcome) -> Vec<Effect> {
        let finished = self.record_finished(&outcome);
        match self.after_stop.take() {
            Some(AfterStop::Replace) => match self.pending.take() {
                Some((item, queue, tracks)) => self.begin(item, queue, tracks),
                None => Vec::new(),
            },
            Some(AfterStop::Next) => self.advance(finished),
            Some(AfterStop::Previous) => match self.history.pop() {
                Some(previous) => {
                    if let Some(f) = finished {
                        self.queue.insert(0, f);
                    }
                    self.start_item(previous, None)
                }
                None => Vec::new(),
            },
            // Ended by itself: repeat it, or continue, only if it played to the end.
            None if outcome.reached_end
                && outcome.error.is_none()
                && self.repeat == Repeat::One =>
            {
                match finished {
                    Some(item) => self.start_item(from_start(item), None),
                    None => Vec::new(),
                }
            }
            None if outcome.reached_end
                && outcome.error.is_none()
                && (self.autoplay || self.repeat == Repeat::All) =>
            {
                self.advance(finished)
            }
            // Stop button, mpv closed by the user, or an error.
            Some(AfterStop::Halt) | None => {
                self.queue.clear();
                self.history.clear();
                Vec::new()
            }
        }
    }

    /// Play the next queued item, or look up the next episode of a series.
    fn advance(&mut self, finished: Option<BaseItem>) -> Vec<Effect> {
        if let Some(f) = &finished {
            self.history.push(f.clone());
        }
        if self.queue.is_empty() && self.repeat == Repeat::All && self.history.len() > 1 {
            // start the queue over (reshuffled if shuffle is on)
            self.queue = self.history.drain(..).map(from_start).collect();
            if self.shuffle {
                self.set_shuffle(true);
            }
        }
        if !self.queue.is_empty() {
            let next = self.queue.remove(0);
            return self.start_item(next, None);
        }
        match finished {
            Some(f) if f.item_type.as_deref() == Some("Episode") && f.series_id.is_some() => {
                self.info("Looking for the next episode…");
                vec![Effect::NextEpisode {
                    series_id: f.series_id.unwrap_or_default(),
                    episode_id: f.id,
                }]
            }
            _ => Vec::new(),
        }
    }

    /// Mark the selected item played/unplayed.
    fn toggle_played(&mut self) -> Vec<Effect> {
        self.change_user_data(|data| UserDataChange::Played(!data.played))
    }

    /// Favorite/unfavorite the selected item.
    fn toggle_favorite(&mut self) -> Vec<Effect> {
        self.change_user_data(|data| UserDataChange::Favorite(!data.is_favorite))
    }

    fn change_user_data(&mut self, f: impl Fn(&UserItemData) -> UserDataChange) -> Vec<Effect> {
        let Some(item) = self.selected_item() else {
            self.info("Nothing selected");
            return Vec::new();
        };
        let change = f(&item.user_data.clone().unwrap_or_default());
        let item_id = item.id.clone();
        self.info("Updating…");
        vec![Effect::SetUserData { item_id, change }]
    }

    // --- track picker ----------------------------------------------------------

    /// Load the selected item's audio and subtitle streams and open the picker.
    fn choose_tracks(&mut self) -> Vec<Effect> {
        let Some(item) = self.selected_item().cloned() else {
            self.info("Nothing selected");
            return Vec::new();
        };
        if is_container(&item) || is_photo(&item) {
            self.info("Select a movie, episode or track to choose its audio and subtitles");
            return Vec::new();
        }
        self.info("Loading audio and subtitle tracks…");
        let queue = self.queue_after(&item);
        let item_id = item.id.clone();
        self.tracks_request = Some((item, queue));
        vec![Effect::FetchTracks { item_id }]
    }

    fn picker_outcome(&mut self, outcome: PickerOutcome) -> Vec<Effect> {
        let Some(dialog) = self.tracks.take() else {
            return Vec::new();
        };
        match outcome {
            PickerOutcome::Cancel => Vec::new(),
            PickerOutcome::Play { audio, subtitle } => {
                let tracks = ChosenTracks {
                    media_source_id: dialog.media_source_id,
                    audio,
                    subtitle,
                };
                self.begin(dialog.item, dialog.queue, Some(tracks))
            }
        }
    }

    /// A key while the track picker is open.
    pub fn tracks_key(&mut self, key: ratatui::crossterm::event::KeyEvent) -> Vec<Effect> {
        match self.tracks.as_mut().and_then(|d| d.picker.handle_key(key)) {
            Some(outcome) => self.picker_outcome(outcome),
            None => Vec::new(),
        }
    }

    /// A mouse event while the track picker is open (it is modal: clicks outside do nothing).
    pub fn tracks_mouse(&mut self, event: MouseEvent, double: bool) -> Vec<Effect> {
        let Some(dialog) = self.tracks.as_mut() else {
            return Vec::new();
        };
        let (col, row) = (event.column, event.row);
        let outcome = match event.kind {
            MouseEventKind::Down(MouseButton::Left) if double => {
                dialog.picker.double_click(col, row)
            }
            MouseEventKind::Down(MouseButton::Left) => dialog.picker.click(col, row),
            MouseEventKind::ScrollUp => {
                dialog.picker.scroll(col, row, false);
                None
            }
            MouseEventKind::ScrollDown => {
                dialog.picker.scroll(col, row, true);
                None
            }
            _ => None,
        };
        match outcome {
            Some(outcome) => self.picker_outcome(outcome),
            None => Vec::new(),
        }
    }

    // --- search ----------------------------------------------------------------

    /// A key typed while the search box is open.
    pub fn handle_text(&mut self, key: TextKey) -> Vec<Effect> {
        let Some(text) = self.search.as_mut() else {
            return Vec::new();
        };
        match key {
            TextKey::Char(c) => text.push(c),
            TextKey::Backspace => {
                text.pop();
            }
            TextKey::DeleteWord => {
                let kept = text.trim_end().rfind(' ').map_or(0, |i| i + 1);
                text.truncate(kept);
            }
            TextKey::Esc => self.search = None,
            TextKey::Enter => {
                let term = text.trim().to_string();
                self.search = None;
                if term.is_empty() {
                    return Vec::new();
                }
                self.focus = Focus::List;
                return self.push_level(format!("Search: {term}"), Source::Search { term });
            }
        }
        Vec::new()
    }

    // --- images ----------------------------------------------------------------

    /// The image the screen wants right now: the selected item's poster, or its
    /// full-size version in the photo viewer.
    pub fn wanted_image(&self) -> Option<ImageKey> {
        if !self.images.enabled() {
            return None;
        }
        let item = self.selected_item()?;
        // the viewer shows the photo itself; elsewhere a track may borrow its album cover
        let item_id = if self.viewer {
            item.has_primary_image().then_some(item.id.as_str())
        } else {
            item.image_item_id()
        }?;
        Some(ImageKey {
            item_id: item_id.to_string(),
            size: if self.viewer {
                ImageSize::Full
            } else {
                ImageSize::Poster
            },
        })
    }

    /// Request the wanted image if it is not cached. Called after every update.
    pub fn image_effects(&mut self) -> Vec<Effect> {
        match self.wanted_image() {
            Some(key) if self.images.get(&key).is_none() => {
                self.images.set(key.clone(), ImageEntry::Waiting);
                vec![Effect::WaitImage { key }]
            }
            _ => Vec::new(),
        }
    }

    /// Keys and clicks while the photo viewer is open.
    fn viewer_action(&mut self, action: Action) -> Vec<Effect> {
        match action {
            Action::Back | Action::Quit => {
                self.viewer = false;
                Vec::new()
            }
            Action::Help => {
                self.show_help = true;
                self.help_scroll = 0;
                Vec::new()
            }
            Action::PressViewer(b) => self.viewer_action(b.action()),
            Action::Up | Action::Previous | Action::PageUp | Action::ScrollUp(_) => {
                self.step_photo(-1)
            }
            Action::SeekBy(n) if n < 0 => self.step_photo(-1),
            Action::Down
            | Action::Next
            | Action::Open
            | Action::Activate
            | Action::PageDown
            | Action::ScrollDown(_) => self.step_photo(1),
            Action::SeekBy(_) => self.step_photo(1),
            _ => Vec::new(),
        }
    }

    /// Select the previous (`-1`) or next (`1`) photo of the list.
    fn step_photo(&mut self, direction: isize) -> Vec<Effect> {
        let Some(level) = self.level() else {
            return Vec::new();
        };
        let (len, more) = (level.items.len(), level.has_more());
        let mut i = level.selected as isize + direction;
        let mut found = None;
        while i >= 0 && (i as usize) < len {
            if is_photo(&level.items[i as usize]) {
                found = Some(i as usize);
                break;
            }
            i += direction;
        }
        if let Some(i) = found {
            return self.move_to(i);
        }
        if direction > 0 && more {
            self.info("Loading more photos…");
            return self.move_to(len.saturating_sub(1));
        }
        self.info(if direction > 0 {
            "Last photo"
        } else {
            "First photo"
        });
        Vec::new()
    }

    /// `(position, count)` of the selected photo among the photos of the list.
    pub fn photo_position(&self) -> Option<(usize, usize)> {
        let level = self.level()?;
        let photos = level.items.iter().filter(|i| is_photo(i)).count();
        let before = level.items[..level.selected.min(level.items.len())]
            .iter()
            .filter(|i| is_photo(i))
            .count();
        Some((before + 1, photos))
    }

    // --- navigation ------------------------------------------------------------

    fn open(&mut self) -> Vec<Effect> {
        let Some(level) = self.level() else {
            return Vec::new();
        };
        let Some(item) = level.items.get(level.selected) else {
            return Vec::new();
        };
        match Source::for_item(item, &level.source) {
            Some(source) => {
                let title = item.name.clone();
                self.status = None;
                self.push_level(title, source)
            }
            None => self.play(),
        }
    }

    fn back(&mut self) -> Vec<Effect> {
        if self.stack.len() > 1 {
            self.stack.pop();
            self.focus = Focus::List;
            self.details_scroll = 0;
            self.status = None;
            // a page may have arrived while this level was in the background
            self.maybe_load_more()
        } else {
            let quit = self.keys.label(Command::Quit);
            self.info(format!("At the top level (press {quit} to quit)"));
            Vec::new()
        }
    }

    fn refresh(&mut self) -> Vec<Effect> {
        let id = self.fresh_id();
        let Some(level) = self.level_mut() else {
            return Vec::new();
        };
        let (title, source) = (level.title.clone(), level.source.clone());
        *level = Level::new(id, title, source);
        self.status = None;
        self.details_scroll = 0;
        self.maybe_load_more()
    }

    fn move_to(&mut self, index: usize) -> Vec<Effect> {
        let Some(level) = self.level_mut() else {
            return Vec::new();
        };
        let new = index.min(level.items.len().saturating_sub(1));
        if new != level.selected {
            level.selected = new;
            self.details_scroll = 0;
        }
        self.maybe_load_more()
    }

    fn move_by(&mut self, delta: isize) -> Vec<Effect> {
        let current = self.level().map_or(0, |l| l.selected);
        self.move_to(current.saturating_add_signed(delta))
    }

    fn cycle_focus(&mut self, step: isize) -> Vec<Effect> {
        let order = Focus::order(&self.visible_buttons(), self.now_playing.is_some());
        let i = order.iter().position(|f| *f == self.focus).unwrap_or(0) as isize;
        let n = order.len() as isize;
        self.focus = order[(i + step).rem_euclid(n) as usize];
        Vec::new()
    }

    /// Whether `button` is the focused element.
    pub fn is_focused(&self, button: Button) -> bool {
        self.focus == Focus::Button(button)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn fixture(name: &str) -> ItemsResult<BaseItem> {
        let text = match name {
            "views" => include_str!("../../tests/fixtures/user_views.json"),
            "movies" => include_str!("../../tests/fixtures/items_movies.json"),
            "shows" => include_str!("../../tests/fixtures/items_shows.json"),
            "seasons" => include_str!("../../tests/fixtures/items_seasons.json"),
            "episodes" => include_str!("../../tests/fixtures/items_episodes.json"),
            _ => panic!("unknown fixture {name}"),
        };
        serde_json::from_str(text).unwrap()
    }

    fn fetch_of(effects: &[Effect]) -> (u64, Source, u32) {
        match effects {
            [
                Effect::Fetch {
                    level_id,
                    source,
                    start_index,
                    ..
                },
            ] => (*level_id, source.clone(), *start_index),
            other => panic!("expected one fetch, got {other:?}"),
        }
    }

    /// Answer the single fetch in `effects` with `page`.
    pub fn deliver(
        app: &mut App,
        effects: Vec<Effect>,
        page: ItemsResult<BaseItem>,
    ) -> Vec<Effect> {
        let (level_id, _, start_index) = fetch_of(&effects);
        app.handle_event(AppEvent::Page {
            level_id,
            start_index,
            result: Ok(page),
        })
    }

    /// An app showing the libraries fixture.
    pub fn started() -> App {
        let mut app = App::new("http://jf.lan:8096", "alice");
        let effects = app.start();
        assert_eq!(fetch_of(&effects).1, Source::Home);
        assert!(deliver(&mut app, effects, fixture("views")).is_empty());
        app
    }

    fn movie(i: usize) -> BaseItem {
        BaseItem {
            id: format!("m{i}"),
            name: format!("Movie {i:03}"),
            item_type: Some("Movie".into()),
            ..Default::default()
        }
    }

    fn page(start: usize, count: usize, total: u32) -> ItemsResult<BaseItem> {
        ItemsResult {
            items: (start..start + count).map(movie).collect(),
            total_record_count: total,
        }
    }

    #[test]
    fn navigation_stack_series_seasons_episodes() {
        let mut app = started();
        assert_eq!(app.level().unwrap().items.len(), 2);
        assert_eq!(app.breadcrumb(), "Home");

        // Shows library → /Items?parentId=t1
        let fx = app.handle_action(Action::Down);
        assert!(fx.is_empty());
        let fx = app.handle_action(Action::Activate);
        assert_eq!(
            fetch_of(&fx).1,
            Source::Children {
                parent_id: "t1".into(),
                view: ListView::default(),
            }
        );
        assert!(app.level().unwrap().loading);
        assert!(deliver(&mut app, fx, fixture("shows")).is_empty());
        assert!(!app.level().unwrap().loading);

        // Series → seasons
        let fx = app.handle_action(Action::Open);
        assert_eq!(
            fetch_of(&fx).1,
            Source::Seasons {
                series_id: "sr1".into()
            }
        );
        deliver(&mut app, fx, fixture("seasons"));

        // Season → episodes
        let fx = app.handle_action(Action::Open);
        assert_eq!(
            fetch_of(&fx).1,
            Source::Episodes {
                series_id: "sr1".into(),
                season_id: "se1".into()
            }
        );
        deliver(&mut app, fx, fixture("episodes"));
        assert_eq!(app.breadcrumb(), "Home › Shows › Example Show › Season 1");

        // Episode → plays it, no navigation
        let fx = app.handle_action(Action::Open);
        assert!(matches!(fx[..], [Effect::Play { .. }]));
        assert_eq!(app.stack.len(), 4);
        assert!(app.now_playing.is_some());

        // back up to the root, then one more back stays put
        for depth in [3, 2, 1, 1] {
            app.handle_action(Action::Back);
            assert_eq!(app.stack.len(), depth);
        }
        assert_eq!(app.level().unwrap().selected, 1, "selection is kept");
    }

    #[test]
    fn stale_responses_are_dropped() {
        let mut app = started();
        let fx = app.handle_action(Action::Open); // Movies
        app.handle_action(Action::Back);
        assert!(deliver(&mut app, fx, fixture("movies")).is_empty());
        assert_eq!(app.stack.len(), 1);
        assert_eq!(app.level().unwrap().items.len(), 2);
    }

    #[test]
    fn pagination_loads_next_page_near_the_end() {
        let mut app = started();
        let fx = app.handle_action(Action::Open);
        assert_eq!(fetch_of(&fx).2, 0);
        // first page of 100 out of 250: selection at 0 is far from the end
        assert!(deliver(&mut app, fx, page(0, 100, 250)).is_empty());
        assert!(app.handle_action(Action::PageDown).is_empty());
        // jump close to the end of the loaded items
        let fx = app.handle_action(Action::Select(100 - LOAD_AHEAD));
        let (_, _, start) = fetch_of(&fx);
        assert_eq!(start, 100);
        // no duplicate request while loading
        assert!(app.handle_action(Action::Down).is_empty());
        assert!(deliver(&mut app, fx, page(100, 100, 250)).is_empty());
        assert_eq!(app.level().unwrap().items.len(), 200);
        // End goes to the last loaded item and fetches the rest
        let fx = app.handle_action(Action::End);
        assert_eq!(app.level().unwrap().selected, 199);
        assert_eq!(fetch_of(&fx).2, 200);
        assert!(deliver(&mut app, fx, page(200, 50, 250)).is_empty());
        assert!(!app.level().unwrap().has_more());
        assert!(app.handle_action(Action::End).is_empty());
        assert_eq!(app.level().unwrap().selected, 249);
    }

    #[test]
    fn small_first_page_with_selection_at_end_loads_again_immediately() {
        let mut app = started();
        let fx = app.handle_action(Action::Open);
        // a server returning fewer items than the page size: still near the end
        let fx = deliver(&mut app, fx, page(0, 10, 30));
        assert_eq!(fetch_of(&fx).2, 10);
    }

    #[test]
    fn errors_go_to_the_status_bar_and_refresh_retries() {
        let mut app = started();
        let fx = app.handle_action(Action::Open);
        let (level_id, _, start_index) = fetch_of(&fx);
        app.handle_event(AppEvent::Page {
            level_id,
            start_index,
            result: Err("not authorized (Items): wrong credentials or expired session".into()),
        });
        let status = app.status.clone().unwrap();
        assert_eq!(status.kind, StatusKind::Error);
        assert!(status.text.contains("jellyfin-tui login"));
        // no retry loop while in error
        assert!(app.handle_action(Action::Down).is_empty());
        let fx = app.handle_action(Action::Refresh);
        let (new_id, _, start) = fetch_of(&fx);
        assert_ne!(new_id, level_id);
        assert_eq!(start, 0);
        assert!(app.status.is_none());
    }

    #[test]
    fn focus_cycles_through_list_and_buttons() {
        let mut app = started();
        assert_eq!(app.focus, Focus::List);
        let expected = [
            Focus::Button(Button::Play),
            Focus::Button(Button::Tracks),
            Focus::Button(Button::MarkPlayed),
            Focus::Button(Button::Favorite),
            Focus::List,
        ];
        for f in expected {
            app.handle_action(Action::FocusNext);
            assert_eq!(app.focus, f);
        }
        app.handle_action(Action::FocusPrev);
        assert_eq!(app.focus, Focus::Button(Button::Favorite));
        // Activate presses the focused button instead of opening
        assert!(matches!(
            app.handle_action(Action::Activate)[..],
            [Effect::SetUserData {
                change: UserDataChange::Favorite(true),
                ..
            }]
        ));
        assert_eq!(app.stack.len(), 1);
        app.handle_action(Action::Select(0));
        assert_eq!(app.focus, Focus::List);
    }

    #[test]
    fn buttons_and_shortcuts_do_the_same_thing() {
        for (button, key_action) in [
            (Button::Play, Action::Play),
            (Button::MarkPlayed, Action::TogglePlayed),
            (Button::Favorite, Action::ToggleFavorite),
        ] {
            let mut by_key = started();
            let mut by_click = started();
            by_key.handle_action(key_action);
            by_click.handle_action(Action::Press(button));
            assert_eq!(by_key.status, by_click.status);
            assert_eq!(by_click.focus, Focus::Button(button));
        }
    }

    #[test]
    fn help_overlay_swallows_actions_and_esc_closes_it() {
        let mut app = started();
        app.handle_action(Action::Help);
        assert!(app.show_help);
        app.handle_action(Action::Down);
        assert_eq!(app.level().unwrap().selected, 0);
        app.handle_action(Action::Back);
        assert!(!app.show_help);
        assert_eq!(app.stack.len(), 1);
        app.handle_action(Action::Help);
        app.handle_action(Action::Quit);
        assert!(app.should_quit);
    }

    #[test]
    fn double_click_row_opens_it_and_wheel_moves_selection() {
        let mut app = started();
        let fx = app.handle_action(Action::OpenRow(1));
        assert_eq!(
            fetch_of(&fx).1,
            Source::Children {
                parent_id: "t1".into(),
                view: ListView::default(),
            }
        );
        app.handle_action(Action::Back);
        app.handle_action(Action::ScrollUp(Pane::List));
        assert_eq!(app.level().unwrap().selected, 0);
        app.handle_action(Action::ScrollDown(Pane::Details));
        app.handle_action(Action::ScrollDown(Pane::Details));
        assert_eq!(app.details_scroll, 2);
        app.handle_action(Action::Down);
        assert_eq!(app.details_scroll, 0, "new selection resets details scroll");
    }

    #[test]
    fn season_without_series_id_uses_parent_source() {
        let season = BaseItem {
            id: "se9".into(),
            item_type: Some("Season".into()),
            is_folder: Some(true),
            ..Default::default()
        };
        let parent = Source::Seasons {
            series_id: "sr9".into(),
        };
        assert_eq!(
            Source::for_item(&season, &parent),
            Some(Source::Episodes {
                series_id: "sr9".into(),
                season_id: "se9".into()
            })
        );
        assert_eq!(Source::for_item(&movie(1), &parent), None);
    }

    #[test]
    fn toggling_played_and_favorite_updates_the_item() {
        let mut app = started();
        let id = app.selected_item().unwrap().id.clone();

        let effects = app.handle_action(Action::TogglePlayed);
        assert_eq!(
            effects,
            vec![Effect::SetUserData {
                item_id: id.clone(),
                change: UserDataChange::Played(true),
            }]
        );
        let data = UserItemData {
            played: true,
            ..Default::default()
        };
        app.handle_event(AppEvent::UserData {
            item_id: id.clone(),
            change: UserDataChange::Played(true),
            result: Ok(data),
        });
        assert!(
            app.selected_item()
                .unwrap()
                .user_data
                .as_ref()
                .unwrap()
                .played
        );
        assert!(app.status.as_ref().unwrap().text.contains("as played"));

        // second press un-marks; favorite toggles independently
        assert!(matches!(
            app.handle_action(Action::TogglePlayed)[..],
            [Effect::SetUserData {
                change: UserDataChange::Played(false),
                ..
            }]
        ));
        assert!(matches!(
            app.handle_action(Action::ToggleFavorite)[..],
            [Effect::SetUserData {
                change: UserDataChange::Favorite(true),
                ..
            }]
        ));

        app.handle_event(AppEvent::UserData {
            item_id: id,
            change: UserDataChange::Favorite(true),
            result: Err("not authorized".into()),
        });
        assert_eq!(app.status.as_ref().unwrap().kind, StatusKind::Error);
    }

    #[test]
    fn play_starts_tracks_and_finishes_playback() {
        let mut app = started();
        // libraries are folders: nothing to play
        assert!(app.handle_action(Action::Play).is_empty());
        assert!(app.now_playing.is_none());

        let fx = app.handle_action(Action::Open);
        deliver(&mut app, fx, page(0, 3, 3));
        let mut resumed = movie(0);
        resumed.user_data = Some(UserItemData {
            playback_position_ticks: 90 * TICKS_PER_SECOND,
            ..Default::default()
        });
        app.stack.last_mut().unwrap().items[0] = resumed.clone();

        let fx = app.handle_action(Action::Play);
        assert_eq!(
            fx,
            vec![Effect::Play {
                item: Box::new(resumed),
                tracks: None,
            }]
        );
        assert!(
            app.status
                .as_ref()
                .unwrap()
                .text
                .contains("Resuming “Movie 000” at 1:30")
        );

        app.handle_event(AppEvent::Playback(PlaybackEvent::Started {
            duration: Some(5400.0),
        }));
        app.handle_event(AppEvent::Playback(PlaybackEvent::Position {
            position: 125.0,
            duration: Some(5400.0),
            paused: true,
        }));
        let np = app.now_playing.clone().unwrap();
        assert_eq!((np.position, np.paused), (125.0, true));
        assert!(app.status.is_none());

        app.handle_event(AppEvent::Playback(PlaybackEvent::Finished(
            PlaybackOutcome {
                item_id: "m0".into(),
                position_ticks: 5400 * TICKS_PER_SECOND,
                runtime_ticks: Some(5400 * TICKS_PER_SECOND),
                reached_end: true,
                method: crate::api::playback::PlayMethod::DirectPlay,
                error: None,
                stopped_reported: true,
            },
        )));
        assert!(app.now_playing.is_none());
        let data = app.selected_item().unwrap().user_data.clone().unwrap();
        assert!(data.played);
        assert_eq!(data.playback_position_ticks, 0);
        assert!(app.status.as_ref().unwrap().text.contains("Finished"));
    }

    #[test]
    fn formats_times() {
        assert_eq!(format_time(0.0), "0:00");
        assert_eq!(format_time(125.9), "2:05");
        assert_eq!(format_time(3723.0), "1:02:03");
    }

    fn track(i: usize) -> BaseItem {
        BaseItem {
            id: format!("t{i}"),
            name: format!("Track {i}"),
            item_type: Some("Audio".into()),
            media_type: Some("Audio".into()),
            album_artist: Some("Band".into()),
            album_id: Some("al1".into()),
            index_number: Some(i as i32),
            ..Default::default()
        }
    }

    fn episode(i: usize) -> BaseItem {
        BaseItem {
            id: format!("e{i}"),
            name: format!("Episode {i}"),
            item_type: Some("Episode".into()),
            series_id: Some("sr1".into()),
            series_name: Some("Show".into()),
            parent_index_number: Some(1),
            index_number: Some(i as i32),
            ..Default::default()
        }
    }

    /// An app showing `items` one level below the libraries.
    pub fn showing(items: Vec<BaseItem>) -> App {
        let mut app = started();
        let fx = app.handle_action(Action::Open);
        let total = items.len() as u32;
        deliver(
            &mut app,
            fx,
            ItemsResult {
                items,
                total_record_count: total,
            },
        );
        app
    }

    fn ended(app: &mut App, id: &str, reached_end: bool) -> Vec<Effect> {
        app.handle_event(AppEvent::Playback(PlaybackEvent::Finished(
            PlaybackOutcome {
                item_id: id.into(),
                position_ticks: 0,
                runtime_ticks: None,
                reached_end,
                method: crate::api::playback::PlayMethod::DirectPlay,
                error: None,
                stopped_reported: true,
            },
        )))
    }

    fn played_id(effects: &[Effect]) -> &str {
        match effects {
            [Effect::Play { item, .. }] => &item.id,
            other => panic!("expected one Play, got {other:?}"),
        }
    }

    const STOP: Effect = Effect::Control(PlayerControl::Stop);

    #[test]
    fn album_tracks_queue_and_autoplay() {
        let mut app = showing((0..3).map(track).collect());
        let fx = app.handle_action(Action::Play);
        assert_eq!(played_id(&fx), "t0");
        assert_eq!(app.now_playing.as_ref().unwrap().title, "Track 0 — Band");
        assert_eq!(app.queue.len(), 2);

        // t0 ends by itself → t1 starts
        assert_eq!(played_id(&ended(&mut app, "t0", true)), "t1");

        // Next: stop t1, then t2 starts
        assert_eq!(app.handle_action(Action::Next), vec![STOP]);
        assert_eq!(played_id(&ended(&mut app, "t1", false)), "t2");
        assert!(app.queue.is_empty());

        // Previous near the start goes back to t1, with t2 queued again
        assert_eq!(app.handle_action(Action::Previous), vec![STOP]);
        assert_eq!(played_id(&ended(&mut app, "t2", false)), "t1");
        assert_eq!(app.queue[0].id, "t2");

        // Previous later in the track restarts it
        app.now_playing.as_mut().unwrap().position = 42.0;
        assert_eq!(
            app.handle_action(Action::Previous),
            vec![Effect::Control(PlayerControl::Seek {
                seconds: 0.0,
                relative: false
            })]
        );

        // Stop clears the queue and nothing else starts
        app.focus = Focus::Player(crate::tui::action::PlayerButton::Stop);
        assert_eq!(app.handle_action(Action::Activate), vec![STOP]);
        assert!(ended(&mut app, "t1", false).is_empty());
        assert!(app.queue.is_empty() && app.now_playing.is_none());
        assert_eq!(
            app.focus,
            Focus::List,
            "player bar gone, focus returns to the list"
        );
    }

    #[test]
    fn closing_mpv_or_disabling_autoplay_stops_the_queue() {
        let mut app = showing((0..3).map(track).collect());
        app.handle_action(Action::Play);
        // user closed mpv mid-track: not reached_end → no autoplay
        assert!(ended(&mut app, "t0", false).is_empty());
        assert!(app.queue.is_empty());

        let mut app = showing((0..3).map(track).collect());
        app.autoplay = false;
        app.handle_action(Action::Play);
        assert!(ended(&mut app, "t0", true).is_empty());
    }

    #[test]
    fn last_episode_of_a_season_looks_up_the_next_one() {
        let mut app = showing(vec![episode(1), episode(2)]);
        app.handle_action(Action::Down);
        assert_eq!(played_id(&app.handle_action(Action::Play)), "e2");
        assert_eq!(
            app.now_playing.as_ref().unwrap().title,
            "Show · S1E2 · Episode 2"
        );
        assert_eq!(
            ended(&mut app, "e2", true),
            vec![Effect::NextEpisode {
                series_id: "sr1".into(),
                episode_id: "e2".into()
            }]
        );
        let mut next = episode(1);
        next.id = "s2e1".into();
        let fx = app.handle_event(AppEvent::NextEpisode(Ok(Some(Box::new(next)))));
        assert_eq!(played_id(&fx), "s2e1");
    }

    #[test]
    fn playing_something_else_replaces_the_current_playback() {
        let mut app = showing((0..3).map(track).collect());
        app.handle_action(Action::Play);
        app.handle_action(Action::End);
        assert_eq!(app.handle_action(Action::Play), vec![STOP]);
        assert_eq!(played_id(&ended(&mut app, "t0", false)), "t2");
        assert!(app.queue.is_empty());
    }

    #[test]
    fn playing_an_album_queues_all_its_tracks() {
        let album = BaseItem {
            id: "al1".into(),
            name: "Album".into(),
            item_type: Some("MusicAlbum".into()),
            is_folder: Some(true),
            ..Default::default()
        };
        let mut app = showing(vec![album]);
        assert_eq!(
            app.handle_action(Action::Play),
            vec![Effect::FetchQueue {
                source: Source::Tracks {
                    album_id: "al1".into()
                }
            }]
        );
        let fx = app.handle_event(AppEvent::Queue(Ok((0..4).map(track).collect())));
        assert_eq!(played_id(&fx), "t0");
        assert_eq!(app.queue.len(), 3);
    }

    fn photo(i: usize) -> BaseItem {
        BaseItem {
            id: format!("p{i}"),
            name: format!("Photo {i}"),
            item_type: Some("Photo".into()),
            ..Default::default()
        }
    }

    fn with_images(mut app: App) -> App {
        app.images = Images::new(Some(ratatui_image::picker::Picker::halfblocks()));
        app
    }

    fn key(id: &str, size: ImageSize) -> ImageKey {
        ImageKey {
            item_id: id.into(),
            size,
        }
    }

    #[test]
    fn images_are_debounced_then_fetched_once() {
        let mut app = with_images(showing((0..3).map(photo).collect()));
        let p0 = key("p0", ImageSize::Poster);
        assert_eq!(
            app.image_effects(),
            vec![Effect::WaitImage { key: p0.clone() }]
        );
        assert!(app.image_effects().is_empty(), "already waiting");

        // the user moved on before the wait ended: nothing is fetched
        app.handle_action(Action::Down);
        assert!(app.handle_event(AppEvent::ImageDue(p0.clone())).is_empty());
        assert!(app.images.get(&p0).is_none());

        // still selected when the wait ends: fetch it
        let p1 = key("p1", ImageSize::Poster);
        assert_eq!(
            app.image_effects(),
            vec![Effect::WaitImage { key: p1.clone() }]
        );
        assert_eq!(
            app.handle_event(AppEvent::ImageDue(p1.clone())),
            vec![Effect::FetchImage { key: p1.clone() }]
        );
        app.handle_event(AppEvent::Image {
            key: p1.clone(),
            result: Ok(Box::new(image::DynamicImage::new_rgb8(2, 2))),
        });
        assert!(matches!(app.images.get(&p1), Some(ImageEntry::Ready(_))));
        assert!(app.image_effects().is_empty(), "cached");
    }

    #[test]
    fn no_images_when_turned_off_or_missing() {
        let mut app = showing((0..2).map(photo).collect());
        assert!(app.image_effects().is_empty(), "images off");
        let mut app = with_images(showing((0..2).map(movie).collect()));
        assert!(app.image_effects().is_empty(), "movie without ImageTags");
        app.handle_action(Action::Play);
        assert!(!app.viewer);
    }

    #[test]
    fn photo_viewer_opens_steps_and_closes() {
        let mut items: Vec<BaseItem> = (0..3).map(photo).collect();
        items.insert(1, movie(9)); // non-photos are skipped
        let mut app = with_images(showing(items));

        assert!(
            app.handle_action(Action::Play).is_empty(),
            "photos never reach mpv"
        );
        assert!(app.viewer);
        assert_eq!(app.photo_position(), Some((1, 3)));
        assert_eq!(
            app.image_effects(),
            vec![Effect::WaitImage {
                key: key("p0", ImageSize::Full)
            }]
        );

        app.handle_action(Action::Next);
        assert_eq!(app.selected_item().unwrap().id, "p1");
        app.handle_action(Action::PressViewer(crate::tui::action::ViewerButton::Next));
        assert_eq!(app.selected_item().unwrap().id, "p2");
        app.handle_action(Action::Next);
        assert_eq!(app.status.as_ref().unwrap().text, "Last photo");
        app.handle_action(Action::Previous);
        assert_eq!(app.selected_item().unwrap().id, "p1");

        // q closes the viewer instead of quitting
        app.handle_action(Action::Quit);
        assert!(!app.viewer && !app.should_quit);
    }

    #[test]
    fn home_lists_sections_then_libraries_and_opens_them() {
        let mut app = App::new("http://jf.lan:8096", "alice");
        let fx = app.start();
        assert_eq!(fetch_of(&fx).1, Source::Home);
        deliver(&mut app, fx, home_page(fixture("views")));
        let names: Vec<_> = app
            .level()
            .unwrap()
            .items
            .iter()
            .map(|i| i.name.as_str())
            .collect();
        assert_eq!(
            names,
            [
                "Continue Watching",
                "Next Up",
                "Recently Added",
                "Favorites",
                "Movies",
                "Shows"
            ]
        );
        // a section opens like a folder; playing it is not possible
        assert!(app.handle_action(Action::Play).is_empty());
        let fx = app.handle_action(Action::Open);
        assert_eq!(fetch_of(&fx).1, Source::Section(Section::ContinueWatching));
        assert_eq!(app.breadcrumb(), "Home › Continue Watching");
        app.handle_action(Action::Back);
        app.handle_action(Action::Down);
        let fx = app.handle_action(Action::Open);
        assert_eq!(fetch_of(&fx).1, Source::Section(Section::NextUp));
    }

    #[test]
    fn search_box_captures_typing_and_opens_results() {
        let mut app = started();
        app.handle_action(Action::Search);
        assert_eq!(app.search.as_deref(), Some(""));
        for c in "the quit".chars() {
            app.handle_text(TextKey::Char(c)); // 'q' is text here, not Quit
        }
        assert!(!app.should_quit);
        app.handle_text(TextKey::DeleteWord);
        assert_eq!(app.search.as_deref(), Some("the "));
        for c in "matrix".chars() {
            app.handle_text(TextKey::Char(c));
        }
        app.handle_text(TextKey::Backspace);
        let fx = app.handle_text(TextKey::Enter);
        assert_eq!(
            fetch_of(&fx).1,
            Source::Search {
                term: "the matri".into()
            }
        );
        assert!(app.search.is_none());
        assert_eq!(app.breadcrumb(), "Home › Search: the matri");

        // Esc cancels, an empty search does nothing
        app.handle_action(Action::Search);
        app.handle_text(TextKey::Char('x'));
        assert!(app.handle_text(TextKey::Esc).is_empty());
        assert!(app.search.is_none());
        app.handle_action(Action::Search);
        assert!(app.handle_text(TextKey::Enter).is_empty());
        assert_eq!(app.stack.len(), 2);
    }

    #[test]
    fn mixed_lists_only_queue_the_same_series() {
        let other_show = BaseItem {
            series_id: Some("sr2".into()),
            ..episode(7)
        };
        // e.g. Continue Watching: Show ep 1, another show, Show ep 2
        let mut app = showing(vec![episode(1), other_show, episode(2)]);
        app.handle_action(Action::Play);
        let queued: Vec<_> = app.queue.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(queued, ["e2"]);
    }

    fn choices(audio: usize, subtitles: usize) -> TrackChoices {
        use crate::api::playback::Track;
        let track = |index: i32, lang: &str| Track {
            index,
            language: Some(lang.into()),
            codec: Some("aac".into()),
            ..Default::default()
        };
        TrackChoices {
            media_source_id: Some("ms1".into()),
            audio: (0..audio).map(|i| track(1 + i as i32, "eng")).collect(),
            subtitles: (0..subtitles)
                .map(|i| track(10 + i as i32, "fra"))
                .collect(),
            default_audio_index: Some(1),
            default_subtitle_index: None,
        }
    }

    fn press(code: ratatui::crossterm::event::KeyCode) -> ratatui::crossterm::event::KeyEvent {
        ratatui::crossterm::event::KeyEvent::new(
            code,
            ratatui::crossterm::event::KeyModifiers::NONE,
        )
    }

    #[test]
    fn track_picker_chooses_streams_then_plays() {
        use ratatui::crossterm::event::KeyCode;
        let mut app = showing(vec![episode(1), episode(2)]);
        assert_eq!(
            app.handle_action(Action::ChooseTracks),
            vec![Effect::FetchTracks {
                item_id: "e1".into()
            }]
        );
        app.handle_event(AppEvent::Tracks {
            item_id: "e1".into(),
            result: Ok(choices(2, 1)),
        });
        assert!(app.tracks.is_some(), "picker open");

        // second audio track, then the subtitle list: French
        app.tracks_key(press(KeyCode::Down));
        app.tracks_key(press(KeyCode::Tab));
        app.tracks_key(press(KeyCode::Down));
        let fx = app.tracks_key(press(KeyCode::Enter));
        assert!(app.tracks.is_none());
        match &fx[..] {
            [Effect::Play { item, tracks }] => {
                assert_eq!(item.id, "e1");
                let t = tracks.clone().unwrap();
                assert_eq!(t.media_source_id.as_deref(), Some("ms1"));
                assert_eq!(t.audio, Some(2));
                assert_eq!(t.subtitle, Some(10));
            }
            other => panic!("expected Play, got {other:?}"),
        }
        // the queue still follows, with default tracks
        assert_eq!(app.queue.len(), 1);
        assert!(matches!(
            &ended(&mut app, "e1", true)[..],
            [Effect::Play { tracks: None, .. }]
        ));
    }

    #[test]
    fn track_picker_cancel_and_nothing_to_choose() {
        use ratatui::crossterm::event::KeyCode;
        let mut app = showing(vec![movie(1)]);
        app.handle_action(Action::ChooseTracks);
        app.handle_event(AppEvent::Tracks {
            item_id: "m1".into(),
            result: Ok(choices(2, 0)),
        });
        assert!(app.tracks_key(press(KeyCode::Esc)).is_empty());
        assert!(app.tracks.is_none() && app.now_playing.is_none());

        // a single audio track and no subtitles: just play
        app.handle_action(Action::ChooseTracks);
        let fx = app.handle_event(AppEvent::Tracks {
            item_id: "m1".into(),
            result: Ok(choices(1, 0)),
        });
        assert!(app.tracks.is_none());
        assert!(matches!(&fx[..], [Effect::Play { tracks: None, .. }]));

        // folders have no tracks
        let mut app = started();
        assert!(app.handle_action(Action::ChooseTracks).is_empty());
    }

    fn resumable(mut item: BaseItem, seconds: i64) -> BaseItem {
        item.user_data = Some(UserItemData {
            playback_position_ticks: seconds * TICKS_PER_SECOND,
            ..Default::default()
        });
        item
    }

    fn played_item(effects: &[Effect]) -> &BaseItem {
        match effects {
            [Effect::Play { item, .. }] => item,
            other => panic!("expected one Play, got {other:?}"),
        }
    }

    #[test]
    fn from_start_ignores_the_resume_position() {
        let mut app = showing(vec![resumable(movie(1), 600), movie(2)]);
        assert!(app.visible_buttons().contains(&Button::FromStart));
        let fx = app.handle_action(Action::PlayFromStart);
        let item = played_item(&fx);
        assert_eq!(item.user_data.as_ref().unwrap().playback_position_ticks, 0);
        assert!(app.status.as_ref().unwrap().text.starts_with("Starting"));

        // not resumable: no From start button, and Tab skips it
        app.handle_action(Action::Stop);
        ended(&mut app, "m1", false);
        app.handle_action(Action::Down);
        assert!(!app.visible_buttons().contains(&Button::FromStart));
        app.handle_action(Action::FocusNext);
        app.handle_action(Action::FocusNext);
        assert_eq!(app.focus, Focus::Button(Button::Tracks));
    }

    #[test]
    fn shuffle_keeps_every_item_and_restores_the_order() {
        let mut app = showing((0..10).map(track).collect());
        app.rng = 42;
        app.handle_action(Action::Play);
        let original: Vec<String> = app.queue.iter().map(|i| i.id.clone()).collect();
        app.handle_action(Action::ToggleShuffle);
        assert!(app.shuffle);
        let mut shuffled: Vec<String> = app.queue.iter().map(|i| i.id.clone()).collect();
        assert_ne!(shuffled, original, "order changed");
        shuffled.sort();
        let mut sorted = original.clone();
        sorted.sort();
        assert_eq!(shuffled, sorted, "same items");

        // one item plays, then shuffle off: original order of what is left
        let next = app.queue[0].id.clone();
        ended(&mut app, "t0", true);
        app.handle_action(Action::ToggleShuffle);
        let left: Vec<String> = app.queue.iter().map(|i| i.id.clone()).collect();
        let expected: Vec<String> = original.into_iter().filter(|id| *id != next).collect();
        assert_eq!(left, expected);
    }

    #[test]
    fn repeat_one_and_all() {
        let mut app = showing((0..2).map(track).collect());
        app.handle_action(Action::Play);
        assert_eq!(app.repeat, Repeat::Off);
        app.handle_action(Action::CycleRepeat);
        app.handle_action(Action::CycleRepeat);
        assert_eq!(app.repeat, Repeat::One);
        assert_eq!(
            played_id(&ended(&mut app, "t0", true)),
            "t0",
            "same track again"
        );

        app.handle_action(Action::CycleRepeat);
        app.handle_action(Action::CycleRepeat);
        assert_eq!(app.repeat, Repeat::All);
        assert_eq!(played_id(&ended(&mut app, "t0", true)), "t1");
        // end of the queue: back to the first track
        assert_eq!(played_id(&ended(&mut app, "t1", true)), "t0");
        assert_eq!(app.queue.len(), 1);

        // repeat all works even with autoplay off; Stop still stops
        app.autoplay = false;
        assert_eq!(played_id(&ended(&mut app, "t0", true)), "t1");
        app.handle_action(Action::Stop);
        assert!(ended(&mut app, "t1", false).is_empty());
    }

    fn at(app: &mut App, position: f64, paused: bool) {
        app.handle_event(AppEvent::Playback(PlaybackEvent::Position {
            position,
            duration: Some(200.0),
            paused,
        }));
    }

    #[test]
    fn media_state_describes_what_plays() {
        let mut app = showing((0..3).map(track).collect());
        assert_eq!(app.media_state(), MediaState::default(), "nothing plays");

        app.handle_action(Action::Play);
        at(&mut app, 42.0, true);
        let state = app.media_state();
        let t = state.track.expect("a track");
        assert_eq!(t.item_id, "t0");
        assert_eq!(t.title, "Track 0", "music: the bare track name");
        assert_eq!(
            t.artists,
            ["Band"],
            "album artist when there are no track artists"
        );
        assert_eq!(t.track_number, Some(0));
        assert_eq!(t.duration, Some(200.0));
        assert_eq!(state.position, 42.0);
        assert!(state.paused);

        let episode = BaseItem {
            id: "e1".into(),
            name: "Pilot".into(),
            item_type: Some("Episode".into()),
            series_name: Some("Show".into()),
            parent_index_number: Some(1),
            index_number: Some(1),
            ..Default::default()
        };
        let mut app = showing(vec![episode]);
        app.handle_action(Action::Play);
        let t = app.media_state().track.unwrap();
        assert_eq!(t.title, "Show · S1E1 · Pilot");
        assert_eq!(t.artists, ["Show"]);
        assert_eq!(t.album, None);
        assert_eq!(t.track_number, None, "episode numbers are in the title");
    }

    #[test]
    fn remote_commands_drive_playback_like_the_keys() {
        let mut app = showing((0..3).map(track).collect());
        // nothing playing: ignored quietly
        assert!(app.remote(Remote::PlayPause).is_empty());
        assert!(app.status.is_none());

        app.handle_action(Action::Play);
        assert_eq!(
            app.remote(Remote::Pause),
            [Effect::Control(PlayerControl::SetPause(true))]
        );
        assert_eq!(
            app.remote(Remote::PlayPause),
            [Effect::Control(PlayerControl::TogglePause)]
        );
        assert_eq!(
            app.remote(Remote::SeekBy(-5.0)),
            [Effect::Control(PlayerControl::Seek {
                seconds: -5.0,
                relative: true
            })]
        );
        // absolute seek only for the item that still plays
        assert!(
            app.remote(Remote::SeekTo {
                item_id: "t2".into(),
                seconds: 3.0
            })
            .is_empty()
        );
        assert_eq!(
            app.remote(Remote::SeekTo {
                item_id: "t0".into(),
                seconds: 30.0
            }),
            [Effect::Control(PlayerControl::Seek {
                seconds: 30.0,
                relative: false
            })]
        );

        // Next goes through the queue, as the n key does
        assert_eq!(app.remote(Remote::Next), [STOP]);
        assert_eq!(played_id(&ended(&mut app, "t0", false)), "t1");

        app.remote(Remote::Shuffle(true));
        assert!(app.shuffle);
        app.remote(Remote::Repeat(Repeat::One));
        assert_eq!(app.media_state().repeat, Repeat::One);
        assert_eq!(app.remote(Remote::Stop), [STOP]);
        assert!(ended(&mut app, "t1", false).is_empty());
    }

    fn preloaded_id(effects: &[Effect]) -> Option<&str> {
        match effects {
            [Effect::Preload { item }] => item.as_ref().map(|i| i.id.as_str()),
            other => panic!("expected one Preload, got {other:?}"),
        }
    }

    fn advanced(app: &mut App, finished: &str, next: &str, reached_end: bool) -> Vec<Effect> {
        app.handle_event(AppEvent::Playback(PlaybackEvent::Advanced {
            finished: PlaybackOutcome {
                item_id: finished.into(),
                position_ticks: 0,
                runtime_ticks: None,
                reached_end,
                method: crate::api::playback::PlayMethod::DirectPlay,
                error: None,
                stopped_reported: true,
            },
            next_item_id: next.into(),
        }))
    }

    #[test]
    fn gapless_follows_the_queue() {
        let mut app = showing((0..3).map(track).collect());
        app.handle_action(Action::Play);
        assert_eq!(preloaded_id(&app.preload_effects()), Some("t1"));
        assert!(app.preload_effects().is_empty(), "sent once");

        // mpv moved on by itself: no new player, the queue follows
        assert!(advanced(&mut app, "t0", "t1", true).is_empty());
        assert_eq!(app.now_playing.as_ref().unwrap().item_id, "t1");
        assert_eq!(app.history.len(), 1);
        assert_eq!(app.queue.len(), 1);
        assert_eq!(preloaded_id(&app.preload_effects()), Some("t2"));

        // the last track: nothing after it
        assert!(advanced(&mut app, "t1", "t2", true).is_empty());
        assert!(
            app.preload_effects().is_empty(),
            "the player has nothing queued either"
        );
    }

    #[test]
    fn remembers_how_each_item_streams() {
        use crate::api::playback::PlayMethod;
        let starting = |method| {
            AppEvent::Playback(PlaybackEvent::Starting {
                method,
                media_source_id: "src".into(),
            })
        };
        let method = |app: &App| app.now_playing.as_ref().unwrap().method;
        let mut app = showing((0..2).map(track).collect());
        app.handle_action(Action::Play);
        assert_eq!(method(&app), None, "unknown until the player says");
        app.handle_event(starting(PlayMethod::Transcode));
        assert_eq!(method(&app), Some(PlayMethod::Transcode));

        // gapless: the next track starts out unknown, then gets its own method
        advanced(&mut app, "t0", "t1", true);
        assert_eq!(method(&app), None);
        app.handle_event(starting(PlayMethod::DirectPlay));
        assert_eq!(method(&app), Some(PlayMethod::DirectPlay));
    }

    #[test]
    fn preload_changes_with_shuffle_repeat_and_autoplay() {
        let mut app = showing((0..6).map(track).collect());
        app.rng = 7;
        app.handle_action(Action::Play);
        assert_eq!(preloaded_id(&app.preload_effects()), Some("t1"));
        app.handle_action(Action::ToggleShuffle);
        let first = app.queue[0].id.clone();
        if first != "t1" {
            assert_eq!(preloaded_id(&app.preload_effects()), Some(first.as_str()));
        }
        // repeat one replays the same track through a new player: no preload
        app.repeat = Repeat::One;
        assert_eq!(preloaded_id(&app.preload_effects()), None);
        app.repeat = Repeat::Off;
        app.autoplay = false;
        assert!(app.preload_effects().is_empty(), "still nothing to preload");
        app.autoplay = true;
        assert_eq!(preloaded_id(&app.preload_effects()), Some(first.as_str()));
    }

    #[test]
    fn repeat_all_preloads_the_first_track_at_the_end() {
        let mut app = showing((0..2).map(track).collect());
        app.handle_action(Action::Play);
        app.repeat = Repeat::All;
        app.preload_effects();
        assert!(advanced(&mut app, "t0", "t1", true).is_empty());
        assert_eq!(preloaded_id(&app.preload_effects()), Some("t0"));
        assert!(advanced(&mut app, "t1", "t0", true).is_empty());
        assert_eq!(app.now_playing.as_ref().unwrap().item_id, "t0");
        assert_eq!(preloaded_id(&app.preload_effects()), Some("t1"));
    }

    #[test]
    fn next_skips_to_the_preloaded_track_in_the_same_player() {
        let mut app = showing((0..3).map(track).collect());
        app.handle_action(Action::Play);
        app.preload_effects();
        assert_eq!(
            app.handle_action(Action::Next),
            [Effect::Control(PlayerControl::SkipToNext)]
        );
        assert!(
            app.preload_effects().is_empty(),
            "left alone while skipping"
        );
        assert!(advanced(&mut app, "t0", "t1", false).is_empty());
        assert!(app.after_stop.is_none());
        assert_eq!(app.now_playing.as_ref().unwrap().item_id, "t1");

        // if the player could not skip, it stops and the next track starts as before
        app.preload_effects();
        app.handle_action(Action::Next);
        assert_eq!(played_id(&ended(&mut app, "t1", false)), "t2");
    }

    #[test]
    fn an_unexpected_advance_stops_playback() {
        let mut app = showing((0..3).map(track).collect());
        app.handle_action(Action::Play);
        app.preload_effects();
        assert_eq!(advanced(&mut app, "t0", "t2", true), [STOP]);
        assert_eq!(app.status.as_ref().unwrap().kind, StatusKind::Error);
    }

    #[test]
    fn videos_are_not_preloaded() {
        let mut app = showing(vec![movie(1), movie(2)]);
        app.handle_action(Action::Play);
        assert!(app.preload_effects().is_empty());
    }

    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn menu_press(app: &mut App, code: KeyCode) -> Vec<Effect> {
        app.menu_key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    /// Move the open menu to `row` and choose it.
    fn choose(app: &mut App, row: usize) -> Vec<Effect> {
        menu_press(app, KeyCode::Home);
        for _ in 0..row {
            menu_press(app, KeyCode::Down);
        }
        menu_press(app, KeyCode::Enter)
    }

    fn fetched_view(effects: &[Effect]) -> ListView {
        let fetch = effects
            .iter()
            .find_map(|e| match e {
                Effect::Fetch {
                    source: Source::Children { view, .. },
                    start_index: 0,
                    ..
                } => Some(view.clone()),
                _ => None,
            })
            .expect("a fresh fetch of the folder");
        assert!(
            effects.iter().any(|e| matches!(e, Effect::SaveViews(_))),
            "saved: {effects:?}"
        );
        fetch
    }

    fn menu_kind(app: &App) -> Option<MenuKind> {
        app.menu.as_ref().map(|d| d.kind)
    }

    #[test]
    fn sort_menu_sorts_on_the_server_and_flips_the_order() {
        let mut app = showing((0..3).map(movie).collect());
        let (parent, _) = app.sortable().unwrap();
        app.handle_action(Action::SortMenu);
        assert_eq!(menu_kind(&app), Some(MenuKind::Sort));
        let rows = app.menu.as_ref().unwrap().menu.rows();
        assert_eq!(rows[0], MenuRow::new("Name", Mark::Radio(true)));
        assert_eq!(rows.len(), SortField::ALL.len() + 2);

        let view = fetched_view(&choose(&mut app, 1));
        assert_eq!((view.sort, view.descending), (SortField::DateAdded, true));
        assert!(app.menu.is_none(), "sorting closes the menu");
        assert!(app.level().unwrap().loading && app.level().unwrap().items.is_empty());
        assert_eq!(app.views.get(&parent), Some(&view));
        assert!(app.status.as_ref().unwrap().text.contains("Date added ↓"));

        // the same field again flips the order; the order rows set it directly
        app.handle_action(Action::SortMenu);
        assert_eq!(
            app.menu.as_ref().unwrap().menu.selected(),
            1,
            "opens on the current field"
        );
        assert!(!fetched_view(&menu_press(&mut app, KeyCode::Enter)).descending);
        app.handle_action(Action::SortMenu);
        assert!(fetched_view(&choose(&mut app, SortField::ALL.len() + 1)).descending);

        // back to the default: forgotten
        app.handle_action(Action::SortMenu);
        assert!(fetched_view(&choose(&mut app, 0)).is_default());
        assert!(app.views.is_empty());
        // choosing what is already set does nothing
        app.handle_action(Action::SortMenu);
        assert!(choose(&mut app, SortField::ALL.len()).is_empty());
    }

    #[test]
    fn filters_combine_and_the_menu_stays_open() {
        let mut app = showing((0..3).map(movie).collect());
        app.handle_action(Action::FilterMenu);
        let view = fetched_view(&choose(&mut app, 1));
        assert_eq!(view.played, PlayedFilter::Unplayed);
        assert_eq!(menu_kind(&app), Some(MenuKind::Filter));
        let view = fetched_view(&choose(&mut app, 3));
        assert!(view.favorites && view.played == PlayedFilter::Unplayed);
        let rows = app.menu.as_ref().unwrap().menu.rows();
        assert_eq!(rows[1].mark, Mark::Radio(true));
        assert_eq!(rows[3].mark, Mark::Check(true));
        assert!(
            app.status
                .as_ref()
                .unwrap()
                .text
                .contains("Unplayed · Favorites")
        );

        // Done closes, Clear resets the filters but keeps the sort
        assert!(choose(&mut app, 6).is_empty());
        assert!(app.menu.is_none());
        app.handle_action(Action::SortMenu);
        choose(&mut app, 2);
        app.handle_action(Action::FilterMenu);
        let view = fetched_view(&choose(&mut app, 5));
        assert!(!view.is_filtered());
        assert_eq!(view.sort, SortField::ReleaseDate);
        assert!(menu_press(&mut app, KeyCode::Esc).is_empty());
        assert!(app.menu.is_none());
    }

    #[test]
    fn genre_submenu_loads_genres_and_returns_to_the_filters() {
        let mut app = showing((0..3).map(movie).collect());
        let (parent, _) = app.sortable().unwrap();
        app.handle_action(Action::FilterMenu);
        assert_eq!(
            choose(&mut app, FILTER_GENRE_ROW),
            [Effect::FetchGenres {
                parent_id: parent.clone()
            }]
        );
        // a stale answer is ignored
        app.handle_event(AppEvent::Genres {
            parent_id: "other".into(),
            result: Ok(vec!["X".into()]),
        });
        assert_eq!(menu_kind(&app), Some(MenuKind::Filter));
        app.handle_event(AppEvent::Genres {
            parent_id: parent.clone(),
            result: Ok(vec!["Action".into(), "Drama".into()]),
        });
        assert_eq!(menu_kind(&app), Some(MenuKind::Genre));
        let view = fetched_view(&choose(&mut app, 2));
        assert_eq!(view.genre.as_deref(), Some("Drama"));
        assert_eq!(
            menu_kind(&app),
            Some(MenuKind::Filter),
            "back to the filters"
        );
        let menu = &app.menu.as_ref().unwrap().menu;
        assert_eq!(menu.selected(), FILTER_GENRE_ROW);
        assert_eq!(menu.rows()[FILTER_GENRE_ROW].label, "Genre: Drama");

        // Esc in the genre menu goes back too; errors keep the filter menu open
        choose(&mut app, FILTER_GENRE_ROW);
        app.handle_event(AppEvent::Genres {
            parent_id: parent.clone(),
            result: Ok(vec!["Drama".into()]),
        });
        assert_eq!(
            app.menu.as_ref().unwrap().menu.selected(),
            1,
            "opens on the current genre"
        );
        menu_press(&mut app, KeyCode::Esc);
        assert_eq!(menu_kind(&app), Some(MenuKind::Filter));
        choose(&mut app, FILTER_GENRE_ROW);
        app.handle_event(AppEvent::Genres {
            parent_id: parent,
            result: Err("boom".into()),
        });
        assert_eq!(menu_kind(&app), Some(MenuKind::Filter));
        assert_eq!(app.status.as_ref().unwrap().kind, StatusKind::Error);
    }

    #[test]
    fn saved_views_apply_when_a_folder_is_opened_again() {
        let mut app = showing((0..3).map(movie).collect());
        app.handle_action(Action::SortMenu);
        choose(&mut app, 3); // rating
        app.handle_action(Action::Back);
        let fx = app.handle_action(Action::Open);
        match fetch_of(&fx).1 {
            Source::Children { view, .. } => assert_eq!(view.sort, SortField::Rating),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn menus_only_where_lists_can_be_sorted() {
        let mut app = started();
        app.handle_action(Action::SortMenu);
        assert!(app.menu.is_none(), "the home screen has a fixed order");
        assert!(
            app.status
                .as_ref()
                .unwrap()
                .text
                .contains("libraries and folders")
        );

        let mut app = showing((0..3).map(movie).collect());
        app.handle_action(Action::FilterMenu);
        // a click outside closes it
        let click = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        };
        assert!(app.menu_mouse(click).is_empty());
        assert!(app.menu.is_none());
    }

    fn linked_track(i: usize) -> BaseItem {
        BaseItem {
            album: Some("Blue Album".into()),
            album_artists: vec![crate::api::models::NameIdPair {
                name: "Band".into(),
                id: "ar1".into(),
            }],
            ..track(i)
        }
    }

    #[test]
    fn go_to_album_opens_it_with_the_track_selected() {
        let mut app = showing((0..3).map(linked_track).collect());
        app.handle_action(Action::Down);
        app.handle_action(Action::Down); // t2
        let fx = app.handle_action(Action::GoToAlbum(None));
        let (level_id, source, _) = fetch_of(&fx);
        assert_eq!(
            source,
            Source::Tracks {
                album_id: "al1".into()
            }
        );
        assert_eq!(app.level().unwrap().title, "Blue Album");
        app.handle_event(AppEvent::Page {
            level_id,
            start_index: 0,
            result: Ok(ItemsResult {
                items: (0..3).map(linked_track).collect(),
                total_record_count: 3,
            }),
        });
        assert_eq!(app.level().unwrap().selected, 2, "the track is selected");

        // already in the album: selects without loading again
        app.handle_action(Action::Home);
        assert!(
            app.handle_action(Action::GoToAlbum(Some(LinkFrom::Selected)))
                .is_empty()
        );
        assert_eq!(app.stack.len(), 3);
    }

    #[test]
    fn go_to_artist_from_the_selection_or_the_player() {
        let mut app = showing((0..2).map(linked_track).collect());
        let fx = app.handle_action(Action::GoToArtist(Some(LinkFrom::Selected)));
        assert_eq!(
            fetch_of(&fx).1,
            Source::ArtistAlbums {
                artist_id: "ar1".into()
            }
        );
        assert_eq!(app.level().unwrap().title, "Band");
        // already there: nothing to load
        assert!(app.handle_action(Action::GoToArtist(None)).is_empty());

        // from the player bar while browsing something without an artist
        let mut app = showing(vec![linked_track(0), movie(1)]);
        app.handle_action(Action::Play);
        app.handle_action(Action::Down); // the movie
        let fx = app.handle_action(Action::GoToAlbum(None));
        assert_eq!(
            fetch_of(&fx).1,
            Source::Tracks {
                album_id: "al1".into()
            },
            "falls back to the playing track"
        );
        // nothing anywhere: a message
        let mut app = showing(vec![movie(1)]);
        assert!(app.handle_action(Action::GoToArtist(None)).is_empty());
        assert!(app.status.as_ref().unwrap().text.contains("No artist"));
    }

    #[test]
    fn keyboard_links_prefer_the_player_when_it_has_focus() {
        let mut app = showing(vec![linked_track(0), linked_track(1)]);
        app.handle_action(Action::Play);
        app.handle_action(Action::Down); // t1 selected, t0 playing
        app.focus = Focus::Player(crate::tui::action::PlayerButton::ALL[0]);
        let fx = app.handle_action(Action::GoToAlbum(None));
        let (level_id, _, _) = fetch_of(&fx);
        app.handle_event(AppEvent::Page {
            level_id,
            start_index: 0,
            result: Ok(ItemsResult {
                items: (0..2).map(linked_track).collect(),
                total_record_count: 2,
            }),
        });
        assert_eq!(app.level().unwrap().selected, 0, "the playing track");
    }

    fn genre(id: &str, name: &str) -> crate::api::models::NameIdPair {
        crate::api::models::NameIdPair {
            name: name.into(),
            id: id.into(),
        }
    }

    fn genre_item(id: &str, name: &str) -> BaseItem {
        BaseItem {
            id: id.into(),
            name: name.into(),
            item_type: Some("MusicGenre".into()),
            ..Default::default()
        }
    }

    #[test]
    fn browse_the_genres_of_a_library_then_open_one() {
        // from inside the library
        let mut app = showing(vec![movie(1)]);
        let fx = app.handle_action(Action::BrowseGenres);
        assert_eq!(
            fetch_of(&fx).1,
            Source::Genres {
                parent_id: "m1".into()
            }
        );
        assert_eq!(app.level().unwrap().title, "Movies genres");
        assert!(
            app.handle_action(Action::BrowseGenres).is_empty(),
            "already there"
        );
        deliver(
            &mut app,
            fx,
            ItemsResult {
                items: vec![genre_item("g1", "Rock"), genre_item("g2", "Jazz")],
                total_record_count: 2,
            },
        );
        // opening a genre lists what is in it, in that library
        app.handle_action(Action::Down);
        let fx = app.handle_action(Action::Open);
        assert_eq!(
            fetch_of(&fx).1,
            Source::Genre(GenreQuery {
                genre_id: "g2".into(),
                parent_id: Some("m1".into()),
            })
        );
        assert_eq!(app.breadcrumb(), "Home › Movies › Movies genres › Jazz");
        assert!(app.level().unwrap().source.paginated());

        // from the home screen: the selected library
        let mut app = started();
        app.handle_action(Action::Down); // Shows
        let fx = app.handle_action(Action::BrowseGenres);
        assert_eq!(
            fetch_of(&fx).1,
            Source::Genres {
                parent_id: "t1".into()
            }
        );
        // somewhere without a library: a message
        let mut app = showing(vec![linked_track(0)]);
        let fx = app.handle_action(Action::GoToAlbum(None));
        deliver(&mut app, fx, page(0, 1, 1));
        assert!(app.handle_action(Action::BrowseGenres).is_empty());
        assert!(app.status.as_ref().unwrap().text.contains("per library"));
    }

    #[test]
    fn go_to_genre_opens_the_only_one_or_asks_which() {
        let one = BaseItem {
            genre_items: vec![genre("g1", "Rock")],
            ..linked_track(0)
        };
        let two = BaseItem {
            genre_items: vec![genre("g1", "Rock"), genre("g2", "Pop")],
            ..linked_track(1)
        };
        let mut app = showing(vec![one, two, movie(2)]);
        let rock = Source::Genre(GenreQuery {
            genre_id: "g1".into(),
            parent_id: None,
        });
        let fx = app.handle_action(Action::GoToGenre(None, None));
        assert_eq!(fetch_of(&fx).1, rock);
        assert_eq!(app.level().unwrap().title, "Rock");
        assert!(
            app.handle_action(Action::GoToGenre(None, None)).is_empty(),
            "the genre list has no genres itself"
        );

        // several: a menu, then the chosen one
        app.handle_action(Action::Back);
        app.handle_action(Action::Down);
        assert!(app.handle_action(Action::GoToGenre(None, None)).is_empty());
        assert!(app.menu.is_some());
        app.menu_key(ratatui::crossterm::event::KeyEvent::from(
            ratatui::crossterm::event::KeyCode::Down,
        ));
        assert!(app.menu.is_some(), "moving keeps it open");
        let fx = app.menu_key(ratatui::crossterm::event::KeyEvent::from(
            ratatui::crossterm::event::KeyCode::Enter,
        ));
        assert!(app.menu.is_none());
        assert_eq!(
            fetch_of(&fx).1,
            Source::Genre(GenreQuery {
                genre_id: "g2".into(),
                parent_id: None,
            })
        );
        assert_eq!(app.level().unwrap().title, "Pop");

        // a click on a genre link names it directly
        app.handle_action(Action::Back);
        let fx = app.handle_action(Action::GoToGenre(Some(LinkFrom::Selected), Some(0)));
        assert_eq!(fetch_of(&fx).1, rock);

        // no genre: a message
        app.handle_action(Action::Back);
        app.handle_action(Action::End); // the movie
        assert!(
            app.handle_action(Action::GoToGenre(Some(LinkFrom::Selected), None))
                .is_empty()
        );
        assert!(app.status.as_ref().unwrap().text.contains("No genre"));
    }

    fn timed_track(i: usize) -> BaseItem {
        BaseItem {
            run_time_ticks: Some(180 * TICKS_PER_SECOND), // 3 minutes
            ..track(i)
        }
    }

    #[test]
    fn list_summary_counts_and_totals_songs_once_loaded() {
        let app = showing((0..3).map(timed_track).collect());
        let (count, ticks) = app.list_summary().unwrap();
        assert_eq!(count, "3 tracks");
        assert_eq!(ticks, 540 * TICKS_PER_SECOND);
        // one track, no durations: just the count
        let app = showing(vec![track(0)]);
        assert_eq!(app.list_summary(), Some(("1 track".into(), 0)));
        // not everything loaded yet: no total
        let mut app = started();
        let fx = app.handle_action(Action::Open);
        deliver(
            &mut app,
            fx,
            ItemsResult {
                items: (0..3).map(timed_track).collect(),
                total_record_count: 300,
            },
        );
        assert_eq!(app.list_summary(), None);
        // a film library: not summed
        assert_eq!(showing(vec![movie(1), movie(2)]).list_summary(), None);
    }

    #[test]
    fn queue_left_adds_the_rest_of_the_queue() {
        let mut app = showing((0..3).map(timed_track).collect());
        assert_eq!(app.queue_left(), None, "nothing playing");
        app.handle_action(Action::Play);
        // the track's own duration until the player reports
        assert_eq!(app.queue_left(), Some(3.0 * 180.0));
        let np = app.now_playing.as_mut().unwrap();
        np.duration = Some(180.0);
        np.position = 60.0;
        assert_eq!(app.queue_left(), Some(120.0 + 2.0 * 180.0));
        // repeating never runs out
        app.repeat = Repeat::All;
        assert_eq!(app.queue_left(), None);
        app.repeat = Repeat::Off;
        // a queued item without a duration: unknown
        app.queue[1].run_time_ticks = None;
        assert_eq!(app.queue_left(), None);
        // the last item: the player already shows its time
        app.queue.clear();
        assert_eq!(app.queue_left(), None);
    }
}
