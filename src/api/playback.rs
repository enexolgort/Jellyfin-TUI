//! Playback: PlaybackInfo, stream URLs, progress reporting. (v0.3.0)
//!
//! Stream URLs carry the access token (`api_key`) because they are handed to
//! mpv. They are wrapped in [`StreamUrl`], whose `Debug`/`Display` redact it.

// Parts of this API are consumed by the TUI, which wires playback separately.
#![allow(dead_code)]

use super::Client;
use super::models::{BaseItem, TICKS_PER_SECOND};
use anyhow::{Context, Result, anyhow, bail};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fmt;
use url::Url;

/// Default `MaxStreamingBitrate` (bits/s) when nothing is configured.
pub const DEFAULT_MAX_STREAMING_BITRATE: u64 = 120_000_000;

/// Query parameters that carry secrets and must never be shown.
const SECRET_PARAMS: &[&str] = &["api_key", "apikey", "token", "x-emby-token"];

pub fn ticks_to_seconds(ticks: i64) -> f64 {
    ticks as f64 / TICKS_PER_SECOND as f64
}

pub fn seconds_to_ticks(seconds: f64) -> i64 {
    if !seconds.is_finite() || seconds <= 0.0 {
        return 0;
    }
    (seconds * TICKS_PER_SECOND as f64).round() as i64
}

// --- PlaybackInfo -------------------------------------------------------------

/// Options for `POST /Items/{id}/PlaybackInfo`.
#[derive(Debug, Clone)]
pub struct PlaybackInfoOptions {
    pub max_streaming_bitrate: u64,
    pub start_time_ticks: Option<i64>,
    /// Ask for a specific media source (versions); `None` lets the server choose.
    pub media_source_id: Option<String>,
    pub audio_stream_index: Option<i32>,
    pub subtitle_stream_index: Option<i32>,
}

impl Default for PlaybackInfoOptions {
    fn default() -> Self {
        Self {
            max_streaming_bitrate: DEFAULT_MAX_STREAMING_BITRATE,
            start_time_ticks: None,
            media_source_id: None,
            audio_stream_index: None,
            subtitle_stream_index: None,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct PlaybackInfoResponse {
    pub media_sources: Vec<MediaSourceInfo>,
    pub play_session_id: Option<String>,
    /// Set when playback is refused, e.g. `NotAllowed`, `NoCompatibleStream`.
    pub error_code: Option<String>,
}

/// One playable version of an item. Contains no secrets except possibly
/// `transcoding_url`, which is therefore excluded from `Debug`.
#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct MediaSourceInfo {
    pub id: String,
    pub name: Option<String>,
    pub container: Option<String>,
    pub protocol: Option<String>,
    pub supports_direct_play: bool,
    pub supports_direct_stream: bool,
    pub supports_transcoding: bool,
    /// Relative to the server base URL; usually embeds the token.
    pub transcoding_url: Option<String>,
    pub run_time_ticks: Option<i64>,
    pub bitrate: Option<i64>,
    pub media_streams: Vec<MediaStream>,
    pub default_audio_stream_index: Option<i32>,
    pub default_subtitle_stream_index: Option<i32>,
}

impl fmt::Debug for MediaSourceInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MediaSourceInfo")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("container", &self.container)
            .field("supports_direct_play", &self.supports_direct_play)
            .field("supports_direct_stream", &self.supports_direct_stream)
            .field("supports_transcoding", &self.supports_transcoding)
            .field(
                "transcoding_url",
                &self.transcoding_url.as_ref().map(|_| "<redacted>"),
            )
            .field("run_time_ticks", &self.run_time_ticks)
            .field("media_streams", &self.media_streams.len())
            .finish()
    }
}

#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct MediaStream {
    /// `Video`, `Audio`, `Subtitle`, `EmbeddedImage`, …
    #[serde(rename = "Type")]
    pub stream_type: String,
    pub index: i32,
    pub codec: Option<String>,
    pub language: Option<String>,
    pub display_title: Option<String>,
    /// The stream's own title tag, e.g. `Commentary`.
    pub title: Option<String>,
    pub channel_layout: Option<String>,
    pub channels: Option<i32>,
    pub is_default: bool,
    pub is_forced: bool,
    pub is_external: bool,
    /// How a subtitle reaches the client (`Embed`, `External`, `Encode`, `Hls`);
    /// only filled in by PlaybackInfo.
    pub delivery_method: Option<String>,
    /// For `External` delivery: a server-relative URL, usually with the token.
    /// Excluded from `Debug`.
    pub delivery_url: Option<String>,
}

impl MediaStream {
    pub fn is_audio(&self) -> bool {
        self.stream_type.eq_ignore_ascii_case("Audio")
    }

    pub fn is_subtitle(&self) -> bool {
        self.stream_type.eq_ignore_ascii_case("Subtitle")
    }

    /// Whether the server delivers this subtitle as a separate file.
    pub fn is_delivered_externally(&self) -> bool {
        self.delivery_method
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case("External"))
    }

    /// Whether the server burns this subtitle into the transcoded video.
    pub fn is_burned_in(&self) -> bool {
        self.delivery_method
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case("Encode"))
    }
}

impl fmt::Debug for MediaStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MediaStream")
            .field("stream_type", &self.stream_type)
            .field("index", &self.index)
            .field("codec", &self.codec)
            .field("language", &self.language)
            .field("display_title", &self.display_title)
            .field("title", &self.title)
            .field("channel_layout", &self.channel_layout)
            .field("is_default", &self.is_default)
            .field("is_forced", &self.is_forced)
            .field("is_external", &self.is_external)
            .field("delivery_method", &self.delivery_method)
            .field(
                "delivery_url",
                &self.delivery_url.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

// --- Track choices ------------------------------------------------------------

/// One audio or subtitle stream the user can pick. Contains no secrets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Track {
    /// Jellyfin's stream index (`MediaStream.Index`), as sent in
    /// `AudioStreamIndex` / `SubtitleStreamIndex`.
    pub index: i32,
    /// ISO 639-2 code as reported by the server, e.g. `eng`.
    pub language: Option<String>,
    /// The server's display title, e.g. `English - AC3 - 5.1 - Default`.
    pub display_title: Option<String>,
    /// The stream's own title tag, e.g. `Commentary`.
    pub title: Option<String>,
    pub codec: Option<String>,
    /// e.g. `5.1`, `stereo` (audio only).
    pub channel_layout: Option<String>,
    pub channels: Option<i32>,
    pub is_default: bool,
    pub is_forced: bool,
    /// A separate file next to the video (subtitles, in practice).
    pub is_external: bool,
    /// `Embed`, `External`, `Encode`, `Hls` when the server said so.
    pub delivery_method: Option<String>,
}

impl From<&MediaStream> for Track {
    fn from(s: &MediaStream) -> Self {
        let text = |v: &Option<String>| v.clone().filter(|t| !t.trim().is_empty());
        Self {
            index: s.index,
            language: text(&s.language),
            display_title: text(&s.display_title),
            title: text(&s.title),
            codec: text(&s.codec),
            channel_layout: text(&s.channel_layout),
            channels: s.channels,
            is_default: s.is_default,
            is_forced: s.is_forced,
            is_external: s.is_external,
            delivery_method: text(&s.delivery_method),
        }
    }
}

/// The audio and subtitle streams of an item's default media source.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrackChoices {
    /// The media source the streams belong to (the server's first/default one).
    pub media_source_id: Option<String>,
    /// Audio streams, ordered by index.
    pub audio: Vec<Track>,
    /// Subtitle streams, ordered by index (embedded and external).
    pub subtitles: Vec<Track>,
    /// The server's default audio stream, if it named one.
    pub default_audio_index: Option<i32>,
    /// The server's default subtitle stream; `-1` or `None` means none.
    pub default_subtitle_index: Option<i32>,
}

impl TrackChoices {
    /// Choices from one media source.
    pub fn from_source(source: &MediaSourceInfo) -> Self {
        let pick = |want: fn(&MediaStream) -> bool| {
            let mut tracks: Vec<Track> = source
                .media_streams
                .iter()
                .filter(|s| want(s))
                .map(Track::from)
                .collect();
            tracks.sort_by_key(|t| t.index);
            tracks
        };
        Self {
            media_source_id: Some(source.id.clone()).filter(|id| !id.is_empty()),
            audio: pick(MediaStream::is_audio),
            subtitles: pick(MediaStream::is_subtitle),
            default_audio_index: source.default_audio_stream_index,
            default_subtitle_index: source.default_subtitle_stream_index,
        }
    }

    /// Whether there is anything worth asking about: more than one audio
    /// stream, or any subtitle stream.
    pub fn has_choice(&self) -> bool {
        self.audio.len() > 1 || !self.subtitles.is_empty()
    }
}

/// `GET /Items/{id}`, only the part we need.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct ItemMediaSources {
    media_sources: Vec<MediaSourceInfo>,
}

/// File extension (and output format) for a subtitle codec, as accepted by
/// Jellyfin's subtitle endpoint, which converts text formats on the fly.
pub fn subtitle_format(codec: Option<&str>) -> &'static str {
    match codec.map(str::to_ascii_lowercase).as_deref() {
        Some("ass") => "ass",
        Some("ssa") => "ssa",
        Some("webvtt" | "vtt") => "vtt",
        Some("ttml") => "ttml",
        Some("pgs" | "pgssub") => "sup",
        Some("sub" | "microdvd") => "sub",
        // subrip, srt, mov_text, unknown: SubRip is the safest conversion target.
        _ => "srt",
    }
}

/// A permissive device profile: mpv plays nearly every container and codec, so
/// direct play is allowed for everything; transcoding falls back to HLS/MP3.
fn device_profile(max_streaming_bitrate: u64) -> serde_json::Value {
    let subtitle_formats = [
        "srt", "subrip", "ass", "ssa", "vtt", "webvtt", "sub", "idx", "pgs", "pgssub", "dvdsub",
        "dvbsub", "ttml", "mov_text", "smi",
    ];
    let mut subtitle_profiles: Vec<serde_json::Value> = subtitle_formats
        .iter()
        .map(|f| json!({ "Format": f, "Method": "Embed" }))
        .collect();
    subtitle_profiles.extend(
        ["srt", "subrip", "ass", "ssa", "vtt", "webvtt", "sub"]
            .iter()
            .map(|f| json!({ "Format": f, "Method": "External" })),
    );
    json!({
        "Name": super::CLIENT_NAME,
        "MaxStreamingBitrate": max_streaming_bitrate,
        "MaxStaticBitrate": max_streaming_bitrate,
        "MusicStreamingTranscodingBitrate": 320_000,
        "DirectPlayProfiles": [
            { "Type": "Video" },
            { "Type": "Audio" }
        ],
        "TranscodingProfiles": [
            {
                "Container": "ts",
                "Type": "Video",
                "VideoCodec": "h264,hevc",
                "AudioCodec": "aac,mp3,ac3,eac3,opus",
                "Protocol": "hls",
                "Context": "Streaming",
                "MaxAudioChannels": "6",
                "BreakOnNonKeyFrames": true
            },
            {
                "Container": "mp3",
                "Type": "Audio",
                "AudioCodec": "mp3",
                "Protocol": "http",
                "Context": "Streaming",
                "MaxAudioChannels": "2"
            }
        ],
        "ContainerProfiles": [],
        "CodecProfiles": [],
        "SubtitleProfiles": subtitle_profiles
    })
}

fn playback_info_body(user_id: &str, options: &PlaybackInfoOptions) -> serde_json::Value {
    let mut body = json!({
        "UserId": user_id,
        "MaxStreamingBitrate": options.max_streaming_bitrate,
        "StartTimeTicks": options.start_time_ticks.unwrap_or(0),
        "EnableDirectPlay": true,
        "EnableDirectStream": true,
        "EnableTranscoding": true,
        "AllowVideoStreamCopy": true,
        "AllowAudioStreamCopy": true,
        "AutoOpenLiveStream": true,
        "DeviceProfile": device_profile(options.max_streaming_bitrate),
    });
    let obj = body.as_object_mut().expect("object literal");
    if let Some(id) = &options.media_source_id {
        obj.insert("MediaSourceId".into(), json!(id));
    }
    if let Some(i) = options.audio_stream_index {
        obj.insert("AudioStreamIndex".into(), json!(i));
    }
    if let Some(i) = options.subtitle_stream_index {
        obj.insert("SubtitleStreamIndex".into(), json!(i));
    }
    body
}

// --- Stream URLs --------------------------------------------------------------

/// A URL that embeds the access token. `Debug` and `Display` redact secrets;
/// use [`StreamUrl::expose`] only to hand it to mpv.
#[derive(Clone, PartialEq, Eq)]
pub struct StreamUrl(Url);

impl StreamUrl {
    /// The full URL including the token. Never log or display it.
    pub fn expose(&self) -> &str {
        self.0.as_str()
    }

    fn redacted(&self) -> String {
        let mut url = self.0.clone();
        if url.query().is_some() {
            let pairs: Vec<(String, String)> = self
                .0
                .query_pairs()
                .map(|(k, v)| {
                    let v = if is_secret_param(&k) {
                        "REDACTED".to_string()
                    } else {
                        v.into_owned()
                    };
                    (k.into_owned(), v)
                })
                .collect();
            url.query_pairs_mut().clear().extend_pairs(pairs);
        }
        let _ = url.set_password(None);
        url.into()
    }
}

impl fmt::Debug for StreamUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "StreamUrl({})", self.redacted())
    }
}

impl fmt::Display for StreamUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.redacted())
    }
}

fn is_secret_param(name: &str) -> bool {
    SECRET_PARAMS.iter().any(|s| name.eq_ignore_ascii_case(s))
}

/// How the server delivers the stream; reported as `PlayMethod`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum PlayMethod {
    DirectPlay,
    DirectStream,
    Transcode,
}

impl PlayMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            PlayMethod::DirectPlay => "DirectPlay",
            PlayMethod::DirectStream => "DirectStream",
            PlayMethod::Transcode => "Transcode",
        }
    }
}

impl fmt::Display for PlayMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The source picked for playback and the URL to open.
#[derive(Debug, Clone)]
pub struct SelectedStream {
    pub url: StreamUrl,
    pub method: PlayMethod,
    pub media_source_id: String,
    pub play_session_id: Option<String>,
    pub run_time_ticks: Option<i64>,
}

/// Whether the item should be streamed from `/Audio` rather than `/Videos`.
pub fn is_audio_media_type(media_type: Option<&str>) -> bool {
    media_type.is_some_and(|t| t.eq_ignore_ascii_case("Audio"))
}

impl Client {
    /// `POST /Items/{id}/PlaybackInfo`: available media sources and a play session id.
    pub async fn playback_info(
        &self,
        user_id: &str,
        item_id: &str,
        options: &PlaybackInfoOptions,
    ) -> Result<PlaybackInfoResponse> {
        let path = format!("Items/{item_id}/PlaybackInfo");
        let body = playback_info_body(user_id, options);
        let info: PlaybackInfoResponse = self
            .execute_json(Method::POST, &path, &[("userId", user_id)], Some(&body))
            .await?;
        if let Some(code) = &info.error_code {
            bail!("the server refused playback: {code}");
        }
        Ok(info)
    }

    /// `GET /Items/{id}?userId=`: one item with its user data (Jellyfin 10.9+),
    /// enough to build a playback request (title, media type, resume position).
    pub async fn playback_item(&self, user_id: &str, item_id: &str) -> Result<BaseItem> {
        let path = format!("Items/{item_id}");
        self.execute_json(Method::GET, &path, &[("userId", user_id)], None)
            .await
    }

    /// The audio and subtitle streams of an item's default (first) media
    /// source, via `GET /Items/{id}?userId=&fields=MediaSources,MediaStreams`.
    ///
    /// This read-only call is used rather than PlaybackInfo: it opens no play
    /// session or live stream, and it lists every stream of the file. The
    /// delivery details PlaybackInfo adds depend on the chosen streams anyway
    /// and are worked out again when playback starts.
    pub async fn media_streams(&self, user_id: &str, item_id: &str) -> Result<TrackChoices> {
        let path = format!("Items/{item_id}");
        let item: ItemMediaSources = self
            .execute_json(
                Method::GET,
                &path,
                &[("userId", user_id), ("fields", "MediaSources,MediaStreams")],
                None,
            )
            .await?;
        Ok(item
            .media_sources
            .first()
            .map(TrackChoices::from_source)
            .unwrap_or_default())
    }

    /// Pick the first source that can be played directly, else the first that
    /// can be transcoded, and build its URL.
    pub fn select_stream(
        &self,
        item_id: &str,
        media_type: Option<&str>,
        info: &PlaybackInfoResponse,
    ) -> Result<SelectedStream> {
        let session = info.play_session_id.as_deref();
        let direct = info
            .media_sources
            .iter()
            .find(|s| s.supports_direct_play || s.supports_direct_stream);
        if let Some(source) = direct {
            let method = if source.supports_direct_play {
                PlayMethod::DirectPlay
            } else {
                PlayMethod::DirectStream
            };
            let audio = is_audio_media_type(media_type);
            return Ok(SelectedStream {
                url: self.direct_stream_url(item_id, audio, &source.id, session)?,
                method,
                media_source_id: source.id.clone(),
                play_session_id: info.play_session_id.clone(),
                run_time_ticks: source.run_time_ticks,
            });
        }
        let transcoded = info
            .media_sources
            .iter()
            .find_map(|s| s.transcoding_url.as_deref().map(|u| (s, u)));
        if let Some((source, relative)) = transcoded {
            return Ok(SelectedStream {
                url: self.transcoding_stream_url(relative)?,
                method: PlayMethod::Transcode,
                media_source_id: source.id.clone(),
                play_session_id: info.play_session_id.clone(),
                run_time_ticks: source.run_time_ticks,
            });
        }
        if info.media_sources.is_empty() {
            bail!("the server returned no media sources for this item");
        }
        bail!("no playable media source: direct play is not allowed and no transcode was offered")
    }

    /// `/Videos/{id}/stream?static=true&…` (or `/Audio/…`) with the token.
    pub fn direct_stream_url(
        &self,
        item_id: &str,
        audio: bool,
        media_source_id: &str,
        play_session_id: Option<&str>,
    ) -> Result<StreamUrl> {
        let token = self.token().ok_or_else(|| anyhow!("not logged in"))?;
        let kind = if audio { "Audio" } else { "Videos" };
        let mut url = self.base.join(&format!("{kind}/{item_id}/stream"))?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("static", "true");
            q.append_pair("mediaSourceId", media_source_id);
            if let Some(s) = play_session_id {
                q.append_pair("playSessionId", s);
            }
            q.append_pair("deviceId", &self.device_id);
            q.append_pair("api_key", token);
        }
        Ok(StreamUrl(url))
    }

    /// Resolve a source's `TranscodingUrl` (relative to the base URL, which may
    /// have a sub-path) and make sure it carries the token.
    pub fn transcoding_stream_url(&self, relative: &str) -> Result<StreamUrl> {
        self.server_relative_url(relative, "TranscodingUrl")
    }

    /// Resolve a subtitle's `DeliveryUrl` from PlaybackInfo like a `TranscodingUrl`.
    pub fn subtitle_delivery_url(&self, relative: &str) -> Result<StreamUrl> {
        self.server_relative_url(relative, "subtitle DeliveryUrl")
    }

    /// `/Videos/{itemId}/{mediaSourceId}/Subtitles/{index}/0/Stream.{format}?api_key=…`:
    /// one subtitle stream as a file (the `0` is the start position in ticks).
    /// Jellyfin converts text subtitles to `format` (`srt`, `ass`, `vtt`, …).
    /// This is the same URL Jellyfin itself puts into `DeliveryUrl`.
    pub fn subtitle_url(
        &self,
        item_id: &str,
        media_source_id: &str,
        index: i32,
        format: &str,
    ) -> Result<StreamUrl> {
        let token = self.token().ok_or_else(|| anyhow!("not logged in"))?;
        let mut url = self.base.join(&format!(
            "Videos/{item_id}/{media_source_id}/Subtitles/{index}/0/Stream.{format}"
        ))?;
        url.query_pairs_mut().append_pair("api_key", token);
        Ok(StreamUrl(url))
    }

    /// Resolve a server-relative URL (the base URL may have a sub-path), refuse
    /// other hosts, and make sure it carries the token.
    fn server_relative_url(&self, relative: &str, what: &str) -> Result<StreamUrl> {
        let mut url = self
            .base
            .join(relative.trim_start_matches('/'))
            .with_context(|| format!("invalid {what} from the server"))?;
        if url.origin() != self.base.origin() {
            bail!("the server returned a {what} for another host");
        }
        let has_key = url.query_pairs().any(|(k, _)| is_secret_param(&k));
        if !has_key {
            let token = self.token().ok_or_else(|| anyhow!("not logged in"))?;
            url.query_pairs_mut().append_pair("api_key", token);
        }
        Ok(StreamUrl(url))
    }

    // --- Reporting ------------------------------------------------------------

    /// `POST /Sessions/Playing`.
    pub async fn report_playback_start(&self, report: &PlaybackReport) -> Result<()> {
        self.execute(
            Method::POST,
            "Sessions/Playing",
            &[],
            Some(&report.to_json()),
        )
        .await?;
        Ok(())
    }

    /// `POST /Sessions/Playing/Progress`.
    pub async fn report_playback_progress(&self, report: &PlaybackReport) -> Result<()> {
        self.execute(
            Method::POST,
            "Sessions/Playing/Progress",
            &[],
            Some(&report.to_json()),
        )
        .await?;
        Ok(())
    }

    /// `POST /Sessions/Playing/Stopped`.
    pub async fn report_playback_stopped(&self, report: &PlaybackReport) -> Result<()> {
        self.execute(
            Method::POST,
            "Sessions/Playing/Stopped",
            &[],
            Some(&report.to_json()),
        )
        .await?;
        Ok(())
    }
}

/// `EventName` of a progress report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ProgressEvent {
    TimeUpdate,
    Pause,
    Unpause,
}

/// Body of the `/Sessions/Playing*` reports.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct PlaybackReport {
    pub item_id: String,
    pub media_source_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub play_session_id: Option<String>,
    pub position_ticks: i64,
    pub is_paused: bool,
    pub is_muted: bool,
    pub can_seek: bool,
    pub play_method: PlayMethod,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_name: Option<ProgressEvent>,
    /// Only meaningful for `Stopped`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
}

impl PlaybackReport {
    pub fn new(stream: &SelectedStream, item_id: &str) -> Self {
        Self {
            item_id: item_id.to_string(),
            media_source_id: stream.media_source_id.clone(),
            play_session_id: stream.play_session_id.clone(),
            position_ticks: 0,
            is_paused: false,
            is_muted: false,
            can_seek: true,
            play_method: stream.method,
            event_name: None,
            failed: false,
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).expect("PlaybackReport serializes")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "s3cr3t-token-value";

    fn client(base: &str) -> Client {
        Client::new(base, "dev1").unwrap().with_token(TOKEN)
    }

    fn fixture() -> PlaybackInfoResponse {
        serde_json::from_str(include_str!("../../tests/fixtures/playback_info.json")).unwrap()
    }

    #[test]
    fn converts_ticks_and_seconds() {
        assert_eq!(ticks_to_seconds(0), 0.0);
        assert_eq!(ticks_to_seconds(TICKS_PER_SECOND * 90), 90.0);
        assert_eq!(ticks_to_seconds(15_000_000), 1.5);
        assert_eq!(seconds_to_ticks(1.5), 15_000_000);
        assert_eq!(seconds_to_ticks(3600.0), 36_000_000_000);
        assert_eq!(seconds_to_ticks(-2.0), 0);
        assert_eq!(seconds_to_ticks(f64::NAN), 0);
        assert_eq!(seconds_to_ticks(ticks_to_seconds(123_456_789)), 123_456_789);
    }

    #[test]
    fn parses_playback_info_fixture() {
        let info = fixture();
        assert_eq!(info.play_session_id.as_deref(), Some("ps123"));
        assert_eq!(info.media_sources.len(), 2);
        let s = &info.media_sources[0];
        assert_eq!(s.id, "src1");
        assert_eq!(s.container.as_deref(), Some("mkv"));
        assert!(s.supports_direct_play);
        assert_eq!(s.run_time_ticks, Some(72_000_000_000));
        assert_eq!(s.media_streams.len(), 3);
        assert_eq!(s.media_streams[1].stream_type, "Audio");
        assert_eq!(s.media_streams[1].language.as_deref(), Some("eng"));
        assert!(info.media_sources[1].transcoding_url.is_some());
        // Debug never shows the transcoding URL (it embeds a token).
        assert!(!format!("{:?}", info.media_sources[1]).contains("0123456789abcdef"));
    }

    #[test]
    fn request_body_has_required_fields() {
        let options = PlaybackInfoOptions {
            start_time_ticks: Some(42),
            subtitle_stream_index: Some(3),
            ..Default::default()
        };
        let body = playback_info_body("u1", &options);
        assert_eq!(body["UserId"], "u1");
        assert_eq!(body["MaxStreamingBitrate"], 120_000_000);
        assert_eq!(body["StartTimeTicks"], 42);
        assert_eq!(body["AutoOpenLiveStream"], true);
        assert_eq!(body["EnableDirectPlay"], true);
        assert_eq!(body["EnableTranscoding"], true);
        assert_eq!(body["SubtitleStreamIndex"], 3);
        assert!(body.get("AudioStreamIndex").is_none());
        let direct = body["DeviceProfile"]["DirectPlayProfiles"]
            .as_array()
            .unwrap();
        assert_eq!(direct.len(), 2);
        assert!(direct.iter().all(|p| p.get("Container").is_none()));
    }

    #[test]
    fn selects_direct_play_first() {
        let c = client("https://media.example.com/jellyfin");
        let s = c.select_stream("item1", Some("Video"), &fixture()).unwrap();
        assert_eq!(s.method, PlayMethod::DirectPlay);
        assert_eq!(s.media_source_id, "src1");
        let url = Url::parse(s.url.expose()).unwrap();
        assert_eq!(url.path(), "/jellyfin/Videos/item1/stream");
        let q: Vec<(String, String)> = url.query_pairs().into_owned().collect();
        assert!(q.contains(&("static".into(), "true".into())));
        assert!(q.contains(&("mediaSourceId".into(), "src1".into())));
        assert!(q.contains(&("playSessionId".into(), "ps123".into())));
        assert!(q.contains(&("api_key".into(), TOKEN.into())));
    }

    #[test]
    fn audio_items_use_audio_endpoint() {
        let c = client("http://localhost:8096");
        let s = c.select_stream("track", Some("Audio"), &fixture()).unwrap();
        assert!(
            s.url
                .expose()
                .starts_with("http://localhost:8096/Audio/track/stream?")
        );
    }

    #[test]
    fn falls_back_to_transcoding_url() {
        let c = client("https://media.example.com/jellyfin/");
        let mut info = fixture();
        info.media_sources[0].supports_direct_play = false;
        info.media_sources[0].supports_direct_stream = false;
        let s = c.select_stream("item1", None, &info).unwrap();
        assert_eq!(s.method, PlayMethod::Transcode);
        assert_eq!(s.media_source_id, "src2");
        let url = Url::parse(s.url.expose()).unwrap();
        assert_eq!(url.path(), "/jellyfin/videos/item1/master.m3u8");
        // The server's ApiKey is kept; no second key is added.
        let keys = url
            .query_pairs()
            .filter(|(k, _)| is_secret_param(k))
            .count();
        assert_eq!(keys, 1);
    }

    #[test]
    fn transcoding_url_gets_token_when_missing() {
        let c = client("http://localhost:8096");
        let url = c
            .transcoding_stream_url("/videos/x/master.m3u8?MediaSourceId=a")
            .unwrap();
        assert!(url.expose().ends_with(&format!("&api_key={TOKEN}")));
        assert!(
            c.transcoding_stream_url("http://evil.example/x.m3u8")
                .is_err()
        );
    }

    #[test]
    fn no_playable_source_is_an_error() {
        let c = client("http://localhost:8096");
        let mut info = fixture();
        for s in &mut info.media_sources {
            s.supports_direct_play = false;
            s.supports_direct_stream = false;
            s.transcoding_url = None;
        }
        assert!(c.select_stream("x", None, &info).is_err());
        assert!(
            c.select_stream("x", None, &PlaybackInfoResponse::default())
                .is_err()
        );
    }

    #[test]
    fn stream_url_redacts_token() {
        let c = client("http://localhost:8096");
        let direct = c.direct_stream_url("i", false, "m", Some("p")).unwrap();
        let transcode = c
            .transcoding_stream_url("/videos/i/master.m3u8?ApiKey=other-secret&x=1")
            .unwrap();
        for url in [direct, transcode] {
            for shown in [format!("{url}"), format!("{url:?}")] {
                assert!(!shown.contains(TOKEN), "{shown}");
                assert!(!shown.contains("other-secret"), "{shown}");
                assert!(shown.contains("REDACTED"), "{shown}");
            }
            assert!(url.expose().contains(TOKEN) || url.expose().contains("other-secret"));
        }
    }

    const TRACKS_FIXTURE: &str = include_str!("../../tests/fixtures/playback_item_tracks.json");

    #[test]
    fn parses_track_choices() {
        let item: ItemMediaSources = serde_json::from_str(TRACKS_FIXTURE).unwrap();
        let choices = TrackChoices::from_source(&item.media_sources[0]);
        assert_eq!(choices.media_source_id.as_deref(), Some("src1"));
        assert_eq!(choices.default_audio_index, Some(1));
        assert_eq!(choices.default_subtitle_index, None);
        // Sorted by index, whatever order the server listed them in.
        let audio: Vec<i32> = choices.audio.iter().map(|t| t.index).collect();
        assert_eq!(audio, [1, 2, 3]);
        let subs: Vec<i32> = choices.subtitles.iter().map(|t| t.index).collect();
        assert_eq!(subs, [4, 5, 6]);
        let eng = &choices.audio[0];
        assert_eq!(eng.language.as_deref(), Some("eng"));
        assert_eq!(eng.codec.as_deref(), Some("eac3"));
        assert_eq!(eng.channel_layout.as_deref(), Some("5.1"));
        assert!(eng.is_default);
        assert_eq!(choices.audio[2].title.as_deref(), Some("Commentary"));
        assert!(choices.subtitles[1].is_forced);
        let external = &choices.subtitles[2];
        assert!(external.is_external);
        assert_eq!(external.delivery_method.as_deref(), Some("External"));
        assert!(choices.has_choice());
        // The secret DeliveryUrl never shows in Debug output.
        assert!(!format!("{choices:?}").contains("fixture-secret-key"));
        assert!(
            !format!("{:?}", item.media_sources[0].media_streams[6]).contains("fixture-secret")
        );
        assert!(
            item.media_sources[0].media_streams[6]
                .delivery_url
                .as_deref()
                .unwrap()
                .contains("fixture-secret-key")
        );
    }

    #[test]
    fn no_choice_without_alternatives() {
        let source = MediaSourceInfo {
            id: "s".into(),
            media_streams: vec![MediaStream {
                stream_type: "Audio".into(),
                index: 1,
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(!TrackChoices::from_source(&source).has_choice());
    }

    #[tokio::test]
    async fn fetches_media_streams() {
        use super::super::test_server::{Route, TestServer};
        let server =
            TestServer::start(vec![Route::json("GET", "/Items/item1", TRACKS_FIXTURE)]).await;
        let c = Client::new(&server.url(), "dev").unwrap().with_token(TOKEN);
        let choices = c.media_streams("u1", "item1").await.unwrap();
        assert_eq!(choices.audio.len(), 3);
        assert_eq!(choices.subtitles.len(), 3);
        let req = server.single_request();
        assert_eq!(req.method, "GET");
        assert_eq!(req.query_param("userId"), Some("u1"));
        assert_eq!(req.query_param("fields"), Some("MediaSources,MediaStreams"));
    }

    #[test]
    fn builds_external_subtitle_url() {
        let c = client("https://media.example.com/jellyfin");
        let url = c.subtitle_url("item1", "src1", 6, "srt").unwrap();
        let parsed = Url::parse(url.expose()).unwrap();
        assert_eq!(
            parsed.path(),
            "/jellyfin/Videos/item1/src1/Subtitles/6/0/Stream.srt"
        );
        assert!(
            parsed
                .query_pairs()
                .any(|(k, v)| k == "api_key" && v == TOKEN)
        );
        for shown in [format!("{url}"), format!("{url:?}")] {
            assert!(!shown.contains(TOKEN), "{shown}");
            assert!(shown.contains("REDACTED"), "{shown}");
        }
        // The server's DeliveryUrl keeps its own key and stays on the server.
        let delivered = c
            .subtitle_delivery_url("/Videos/item1/src1/Subtitles/6/0/Stream.srt?ApiKey=k")
            .unwrap();
        assert_eq!(
            Url::parse(delivered.expose()).unwrap().path(),
            "/jellyfin/Videos/item1/src1/Subtitles/6/0/Stream.srt"
        );
        assert!(!delivered.expose().contains(TOKEN));
        assert!(
            c.subtitle_delivery_url("https://evil.example/x.srt")
                .is_err()
        );
        assert!(
            Client::new("http://h", "d")
                .unwrap()
                .subtitle_url("i", "s", 1, "srt")
                .is_err()
        );
    }

    #[test]
    fn subtitle_formats() {
        assert_eq!(subtitle_format(Some("subrip")), "srt");
        assert_eq!(subtitle_format(Some("ASS")), "ass");
        assert_eq!(subtitle_format(Some("webvtt")), "vtt");
        assert_eq!(subtitle_format(Some("mov_text")), "srt");
        assert_eq!(subtitle_format(Some("PGSSUB")), "sup");
        assert_eq!(subtitle_format(None), "srt");
    }

    #[test]
    fn report_serializes_like_jellyfin_expects() {
        let c = client("http://localhost:8096");
        let stream = c.select_stream("item1", None, &fixture()).unwrap();
        let mut report = PlaybackReport::new(&stream, "item1");
        report.position_ticks = 50;
        report.event_name = Some(ProgressEvent::Unpause);
        let v = report.to_json();
        assert_eq!(v["ItemId"], "item1");
        assert_eq!(v["MediaSourceId"], "src1");
        assert_eq!(v["PlaySessionId"], "ps123");
        assert_eq!(v["PositionTicks"], 50);
        assert_eq!(v["IsPaused"], false);
        assert_eq!(v["CanSeek"], true);
        assert_eq!(v["PlayMethod"], "DirectPlay");
        assert_eq!(v["EventName"], "Unpause");
        assert!(v.get("Failed").is_none());
        report.event_name = None;
        assert!(report.to_json().get("EventName").is_none());
    }
}
