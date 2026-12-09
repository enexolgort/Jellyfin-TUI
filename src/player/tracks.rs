//! Turning a chosen Jellyfin audio/subtitle stream into mpv settings.
//!
//! Jellyfin numbers all streams of a file together (`MediaStream.Index`:
//! video, audio, subtitles, external files, …); mpv numbers tracks per type,
//! from 1, in file order. So for direct play an embedded stream becomes the
//! N-th embedded stream of its type ordered by index. External subtitle files
//! are not in the file at all: mpv fetches them from the server (`sub-add`).
//! For transcodes the server has already applied the choice (PlaybackInfo got
//! the indexes), so only "subtitles off" and external subtitles matter.

use crate::api::Client;
use crate::api::playback::{MediaSourceInfo, MediaStream, PlayMethod, StreamUrl, subtitle_format};

/// A value for mpv's `--aid` / `--sid`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MpvTrack {
    /// mpv's 1-based track id within its type.
    Id(u32),
    /// No track (`no`).
    Off,
}

impl MpvTrack {
    /// The option value, e.g. `2` or `no`.
    pub fn value(self) -> String {
        match self {
            MpvTrack::Id(id) => id.to_string(),
            MpvTrack::Off => "no".to_string(),
        }
    }
}

/// What to tell mpv about tracks for one playback.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackPlan {
    /// `--aid`; `None` keeps mpv's choice.
    pub aid: Option<MpvTrack>,
    /// `--sid`; `None` keeps mpv's choice.
    pub sid: Option<MpvTrack>,
    /// An external subtitle to add with `sub-add <url> select` once the file
    /// is loaded. Contains the token; `Debug` redacts it.
    pub external_subtitle: Option<StreamUrl>,
    /// Choices that could not be honoured (shown to the user, no secrets).
    pub warnings: Vec<String>,
}

/// mpv's track id for the embedded audio or subtitle stream with Jellyfin
/// index `index`: its 1-based position among the embedded streams of the same
/// type, ordered by index. `None` for external, unknown or other streams.
pub fn mpv_track_id(streams: &[MediaStream], index: i32) -> Option<u32> {
    let target = streams.iter().find(|s| s.index == index)?;
    if target.is_external || !(target.is_audio() || target.is_subtitle()) {
        return None;
    }
    let position = streams
        .iter()
        .filter(|s| {
            !s.is_external
                && s.stream_type.eq_ignore_ascii_case(&target.stream_type)
                && s.index <= index
        })
        .count();
    u32::try_from(position).ok()
}

/// Work out the mpv settings for the chosen streams of `source`.
/// `subtitle == Some(-1)` (any negative) turns subtitles off.
pub fn plan_tracks(
    client: &Client,
    item_id: &str,
    source: &MediaSourceInfo,
    method: PlayMethod,
    audio: Option<i32>,
    subtitle: Option<i32>,
) -> TrackPlan {
    let direct = method != PlayMethod::Transcode;
    let streams = &source.media_streams;
    let mut plan = TrackPlan::default();

    if let Some(index) = audio.filter(|i| *i >= 0)
        && direct
    {
        match streams.iter().find(|s| s.index == index && s.is_audio()) {
            Some(stream) if stream.is_external => plan
                .warnings
                .push("external audio tracks are not supported; using the default".into()),
            Some(_) => plan.aid = mpv_track_id(streams, index).map(MpvTrack::Id),
            None => plan
                .warnings
                .push(format!("audio stream {index} not found; using the default")),
        }
    }

    match subtitle {
        None => {}
        Some(i) if i < 0 => plan.sid = Some(MpvTrack::Off),
        Some(index) => {
            let Some(stream) = streams.iter().find(|s| s.index == index && s.is_subtitle()) else {
                plan.warnings.push(format!(
                    "subtitle stream {index} not found; using the default"
                ));
                return plan;
            };
            if direct && !stream.is_external {
                plan.sid = mpv_track_id(streams, index).map(MpvTrack::Id);
            } else if stream.is_burned_in() {
                // Transcode: the server draws it into the video.
            } else if stream.is_external || stream.is_delivered_externally() {
                let url = match stream.delivery_url.as_deref() {
                    Some(relative) => client.subtitle_delivery_url(relative),
                    None => client.subtitle_url(
                        item_id,
                        &source.id,
                        index,
                        subtitle_format(stream.codec.as_deref()),
                    ),
                };
                match url {
                    Ok(url) => plan.external_subtitle = Some(url),
                    Err(e) => plan
                        .warnings
                        .push(format!("could not load the external subtitle: {e:#}")),
                }
            }
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "plan-s3cret";

    fn stream(kind: &str, index: i32, external: bool) -> MediaStream {
        MediaStream {
            stream_type: kind.into(),
            index,
            is_external: external,
            ..Default::default()
        }
    }

    /// Listed out of order, with an external subtitle numbered before the
    /// embedded ones (as Jellyfin 10.9+ does) and one after.
    fn streams() -> Vec<MediaStream> {
        vec![
            stream("Subtitle", 7, false),
            stream("Video", 2, false),
            stream("Subtitle", 0, true),
            stream("Audio", 4, false),
            stream("Audio", 3, false),
            stream("Subtitle", 5, false),
            stream("EmbeddedImage", 8, false),
            stream("Subtitle", 1, true),
            stream("Subtitle", 9, true),
            stream("Audio", 6, false),
        ]
    }

    #[test]
    fn maps_indexes_to_mpv_ids() {
        let s = streams();
        // audio 3, 4, 6 → 1, 2, 3
        assert_eq!(mpv_track_id(&s, 3), Some(1));
        assert_eq!(mpv_track_id(&s, 4), Some(2));
        assert_eq!(mpv_track_id(&s, 6), Some(3));
        // embedded subtitles 5, 7 → 1, 2 (externals 0, 1, 9 don't count)
        assert_eq!(mpv_track_id(&s, 5), Some(1));
        assert_eq!(mpv_track_id(&s, 7), Some(2));
        // external, video, image, unknown: no mpv id
        assert_eq!(mpv_track_id(&s, 0), None);
        assert_eq!(mpv_track_id(&s, 9), None);
        assert_eq!(mpv_track_id(&s, 2), None);
        assert_eq!(mpv_track_id(&s, 8), None);
        assert_eq!(mpv_track_id(&s, 42), None);
    }

    fn source() -> MediaSourceInfo {
        let mut streams = streams();
        streams[2].codec = Some("subrip".into());
        streams[8].codec = Some("ass".into());
        streams[8].delivery_method = Some("External".into());
        streams[8].delivery_url =
            Some("/Videos/item1/src1/Subtitles/9/0/Stream.ass?ApiKey=k".into());
        MediaSourceInfo {
            id: "src1".into(),
            media_streams: streams,
            ..Default::default()
        }
    }

    fn client() -> Client {
        Client::new("http://localhost:8096", "dev")
            .unwrap()
            .with_token(TOKEN)
    }

    #[test]
    fn direct_play_plans() {
        let c = client();
        let plan = |a, s| plan_tracks(&c, "item1", &source(), PlayMethod::DirectPlay, a, s);
        assert_eq!(plan(None, None), TrackPlan::default());
        let p = plan(Some(6), Some(7));
        assert_eq!(p.aid, Some(MpvTrack::Id(3)));
        assert_eq!(p.sid, Some(MpvTrack::Id(2)));
        assert!(p.external_subtitle.is_none());
        assert!(p.warnings.is_empty());
        assert_eq!(plan(None, Some(-1)).sid, Some(MpvTrack::Off));

        // External without DeliveryUrl: built from the item, source and codec.
        let p = plan(Some(4), Some(0));
        assert_eq!(p.aid, Some(MpvTrack::Id(2)));
        assert_eq!(p.sid, None);
        let url = p.external_subtitle.unwrap();
        assert!(
            url.expose()
                .starts_with("http://localhost:8096/Videos/item1/src1/Subtitles/0/0/Stream.srt?")
        );
        assert!(url.expose().contains(TOKEN));
        assert!(!format!("{url:?}").contains(TOKEN));

        // External with the server's DeliveryUrl: that one is used.
        let url = plan(None, Some(9)).external_subtitle.unwrap();
        assert!(url.expose().contains("/Subtitles/9/0/Stream.ass?ApiKey=k"));

        // Unknown indexes keep the defaults and say so.
        let p = plan(Some(42), Some(43));
        assert_eq!((p.aid, p.sid), (None, None));
        assert_eq!(p.warnings.len(), 2);
    }

    #[test]
    fn transcode_plans() {
        let c = client();
        let mut src = source();
        let plan = |src: &MediaSourceInfo, a, s| {
            plan_tracks(&c, "item1", src, PlayMethod::Transcode, a, s)
        };
        // The server applied the audio choice: mpv's default is right.
        assert_eq!(plan(&src, Some(6), None).aid, None);
        assert_eq!(plan(&src, None, Some(-1)).sid, Some(MpvTrack::Off));
        // Embedded subtitle delivered externally (from PlaybackInfo).
        src.media_streams[5].delivery_method = Some("External".into());
        assert!(plan(&src, None, Some(5)).external_subtitle.is_some());
        // Burned in: nothing to do.
        src.media_streams[0].delivery_method = Some("Encode".into());
        assert_eq!(plan(&src, None, Some(7)), TrackPlan::default());
        // External file: still fetched separately.
        assert!(plan(&src, None, Some(0)).external_subtitle.is_some());
    }

    #[test]
    fn plan_debug_hides_the_token() {
        let p = plan_tracks(
            &client(),
            "item1",
            &source(),
            PlayMethod::DirectPlay,
            None,
            Some(0),
        );
        assert!(!format!("{p:?}").contains(TOKEN));
    }

    #[test]
    fn option_values() {
        assert_eq!(MpvTrack::Id(3).value(), "3");
        assert_eq!(MpvTrack::Off.value(), "no");
    }
}
