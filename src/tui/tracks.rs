//! The track picker: a modal dialog to choose the audio and subtitle streams
//! before playing.
//!
//! Self-contained (no dependency on `App`): it owns its state and records its
//! own clickable regions while rendering. The app opens it with the
//! [`TrackChoices`] of an item, routes keys to [`TrackPicker::handle_key`] and
//! clicks to [`TrackPicker::click`], draws it with [`TrackPicker::render`] on
//! top of the screen, and acts on the [`PickerOutcome`].
//!
//! Keys: `↑`/`↓` (`k`/`j`) move, `Home`/`End` jump, `Tab`/`Shift+Tab`/`←`/`→`
//! (`h`/`l`) switch list, `Enter` plays, `Esc` cancels. Mouse: click a row to
//! select it (double-click plays), click the buttons, wheel scrolls a list.

// Wired into the app by the lead; only tests use it until then.
#![allow(dead_code)]

use super::hit::HitMap;
use crate::api::playback::{Track, TrackChoices};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};

const ACCENT: Color = Color::Yellow;

/// `SubtitleStreamIndex` meaning "no subtitles".
pub const SUBTITLES_OFF: i32 = -1;

pub const PLAY_LABEL: &str = "[▶ Play (Enter)]";
pub const CANCEL_LABEL: &str = "[Cancel (Esc)]";

/// What the user decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerOutcome {
    /// Play with these Jellyfin stream indexes (put them into
    /// `PlayRequest::audio_stream_index` / `subtitle_stream_index`).
    /// `audio` is `None` when the item has no audio stream; `subtitle` is
    /// `None` when it has no subtitle stream, `Some(-1)` for "Off".
    Play {
        audio: Option<i32>,
        subtitle: Option<i32>,
    },
    Cancel,
}

/// One of the two lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerList {
    Audio,
    Subtitles,
}

impl PickerList {
    fn other(self) -> Self {
        match self {
            PickerList::Audio => PickerList::Subtitles,
            PickerList::Subtitles => PickerList::Audio,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerButton {
    Play,
    Cancel,
}

/// Clickable parts of the dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerTarget {
    /// The dialog as a whole (catches clicks that hit nothing else).
    Dialog,
    /// A list pane (border, empty space).
    List(PickerList),
    /// A row of a list, by row number (in the subtitle list row 0 is "Off").
    Row(PickerList, usize),
    Button(PickerButton),
}

/// State of the track picker.
#[derive(Debug, Clone)]
pub struct TrackPicker {
    /// Shown in the dialog title, e.g. the item name.
    title: String,
    audio: Vec<Track>,
    subtitles: Vec<Track>,
    /// Which list the keys move in.
    focus: PickerList,
    /// Selected row in each list (subtitles: 0 = Off).
    audio_selected: usize,
    subtitle_selected: usize,
    /// First visible row of each list (kept by `render`).
    audio_offset: usize,
    subtitle_offset: usize,
    /// Clickable regions of the last render.
    hits: HitMap<PickerTarget>,
    /// The dialog's rectangle in the last render.
    area: Option<Rect>,
}

impl TrackPicker {
    /// A picker for `choices`, preselecting the server's default streams
    /// (or those marked default; subtitles default to Off).
    pub fn new(choices: &TrackChoices) -> Self {
        let audio_selected = position(&choices.audio, choices.default_audio_index)
            .or_else(|| choices.audio.iter().position(|t| t.is_default))
            .unwrap_or(0);
        let subtitle_selected = position(&choices.subtitles, choices.default_subtitle_index)
            .or_else(|| choices.subtitles.iter().position(|t| t.is_default))
            .map_or(0, |i| i + 1);
        Self {
            title: String::new(),
            audio: choices.audio.clone(),
            subtitles: choices.subtitles.clone(),
            focus: if choices.audio.is_empty() {
                PickerList::Subtitles
            } else {
                PickerList::Audio
            },
            audio_selected,
            subtitle_selected,
            audio_offset: 0,
            subtitle_offset: 0,
            hits: HitMap::default(),
            area: None,
        }
    }

    /// Show `title` (e.g. the item's name) in the dialog's title bar.
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    /// Preselect a previous choice (same meaning as [`PickerOutcome::Play`]);
    /// indexes that are not in the lists are ignored.
    pub fn with_current(mut self, audio: Option<i32>, subtitle: Option<i32>) -> Self {
        if let Some(i) = position(&self.audio, audio) {
            self.audio_selected = i;
        }
        match subtitle {
            Some(i) if i < 0 => self.subtitle_selected = 0,
            other => {
                if let Some(i) = position(&self.subtitles, other) {
                    self.subtitle_selected = i + 1;
                }
            }
        }
        self
    }

    pub fn focus(&self) -> PickerList {
        self.focus
    }

    /// The selected row of `list` (subtitles: 0 = Off).
    pub fn selected_row(&self, list: PickerList) -> usize {
        match list {
            PickerList::Audio => self.audio_selected,
            PickerList::Subtitles => self.subtitle_selected,
        }
    }

    /// The Jellyfin index of the selected audio stream.
    pub fn selected_audio(&self) -> Option<i32> {
        self.audio.get(self.audio_selected).map(|t| t.index)
    }

    /// The selected subtitle: `None` without subtitle streams, `-1` for Off.
    pub fn selected_subtitle(&self) -> Option<i32> {
        if self.subtitles.is_empty() {
            return None;
        }
        Some(match self.subtitle_selected {
            0 => SUBTITLES_OFF,
            row => self.subtitles[row - 1].index,
        })
    }

    /// The outcome of confirming now.
    pub fn play(&self) -> PickerOutcome {
        PickerOutcome::Play {
            audio: self.selected_audio(),
            subtitle: self.selected_subtitle(),
        }
    }

    fn rows(&self, list: PickerList) -> usize {
        match list {
            PickerList::Audio => self.audio.len(),
            PickerList::Subtitles => self.subtitles.len() + 1,
        }
    }

    fn selected_mut(&mut self, list: PickerList) -> &mut usize {
        match list {
            PickerList::Audio => &mut self.audio_selected,
            PickerList::Subtitles => &mut self.subtitle_selected,
        }
    }

    /// Move the selection in the focused list by `delta` rows (clamped).
    pub fn move_by(&mut self, delta: isize) {
        let list = self.focus;
        self.move_in(list, delta);
    }

    fn move_in(&mut self, list: PickerList, delta: isize) {
        let last = self.rows(list).saturating_sub(1);
        let selected = self.selected_mut(list);
        *selected = selected.saturating_add_signed(delta).min(last);
    }

    pub fn up(&mut self) {
        self.move_by(-1);
    }

    pub fn down(&mut self) {
        self.move_by(1);
    }

    /// Switch between the audio and subtitle lists. A list with nothing to
    /// choose (no audio stream) is skipped.
    pub fn switch_list(&mut self) {
        let other = self.focus.other();
        if self.rows(other) > 0 {
            self.focus = other;
        }
    }

    /// Handle a key press; `Some` when the dialog should close.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<PickerOutcome> {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            // Ctrl+C closes the dialog like Esc (the app may also quit).
            return matches!(key.code, KeyCode::Char('c' | 'C')).then_some(PickerOutcome::Cancel);
        }
        match key.code {
            KeyCode::Enter => return Some(self.play()),
            KeyCode::Esc | KeyCode::Backspace => return Some(PickerOutcome::Cancel),
            KeyCode::Up | KeyCode::Char('k') => self.up(),
            KeyCode::Down | KeyCode::Char('j') => self.down(),
            KeyCode::PageUp => self.move_by(-10),
            KeyCode::PageDown => self.move_by(10),
            KeyCode::Home | KeyCode::Char('g') => self.move_by(isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') => self.move_by(isize::MAX / 2),
            KeyCode::Tab
            | KeyCode::BackTab
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Char('h' | 'l') => self.switch_list(),
            _ => {}
        }
        None
    }

    /// Whether `(column, row)` is inside the dialog (as last rendered). The
    /// dialog is modal: the app should not pass clicks outside it elsewhere.
    pub fn contains(&self, column: u16, row: u16) -> bool {
        self.hits.at(column, row).is_some()
    }

    /// What is at `(column, row)` in the last render.
    pub fn target_at(&self, column: u16, row: u16) -> Option<PickerTarget> {
        self.hits.at(column, row)
    }

    /// A left click: selects a row (and focuses its list), or presses a button.
    pub fn click(&mut self, column: u16, row: u16) -> Option<PickerOutcome> {
        match self.hits.at(column, row)? {
            PickerTarget::Row(list, i) => {
                self.focus = list;
                *self.selected_mut(list) = i;
                None
            }
            PickerTarget::List(list) => {
                if self.rows(list) > 0 {
                    self.focus = list;
                }
                None
            }
            PickerTarget::Button(PickerButton::Play) => Some(self.play()),
            PickerTarget::Button(PickerButton::Cancel) => Some(PickerOutcome::Cancel),
            PickerTarget::Dialog => None,
        }
    }

    /// A double click: on a row, selects it and plays; otherwise like a click.
    pub fn double_click(&mut self, column: u16, row: u16) -> Option<PickerOutcome> {
        let outcome = self.click(column, row);
        match self.hits.at(column, row) {
            Some(PickerTarget::Row(..)) => Some(self.play()),
            _ => outcome,
        }
    }

    /// The mouse wheel over a list moves its selection.
    pub fn scroll(&mut self, column: u16, row: u16, down: bool) {
        let list = match self.hits.at(column, row) {
            Some(PickerTarget::Row(list, _) | PickerTarget::List(list)) => list,
            _ => return,
        };
        self.move_in(list, if down { 1 } else { -1 });
    }

    // --- Rendering -------------------------------------------------------------

    fn labels(&self, list: PickerList) -> Vec<String> {
        match list {
            PickerList::Audio => self.audio.iter().map(track_label).collect(),
            PickerList::Subtitles => std::iter::once("Off".to_string())
                .chain(self.subtitles.iter().map(track_label))
                .collect(),
        }
    }

    /// Draw the dialog centred in `area` and record its clickable regions.
    pub fn render(&mut self, frame: &mut Frame, area: Rect) {
        self.hits.clear();
        let audio_labels = self.labels(PickerList::Audio);
        let subtitle_labels = self.labels(PickerList::Subtitles);
        let widest = audio_labels
            .iter()
            .chain(&subtitle_labels)
            .map(|l| Span::raw(l.as_str()).width())
            .max()
            .unwrap_or(0) as u16;
        // Each list: borders (2) + marker (2) + label + padding (1).
        let buttons_width = (PLAY_LABEL.chars().count() + CANCEL_LABEL.chars().count() + 2) as u16;
        let width = ((widest + 5) * 2 + 2)
            .max(buttons_width + 4)
            .max(44)
            .min(area.width);
        let rows = self
            .rows(PickerList::Audio)
            .max(self.rows(PickerList::Subtitles)) as u16;
        // Dialog borders (2) + list borders (2) + rows + spacer and buttons (2).
        let height = (rows.max(1) + 6).min(area.height);
        let dialog = Rect::new(
            area.x + (area.width - width) / 2,
            area.y + (area.height - height) / 2,
            width,
            height,
        );
        self.area = Some(dialog);
        frame.render_widget(Clear, dialog);
        let title = if self.title.is_empty() {
            " Audio & subtitles ".to_string()
        } else {
            format!(" Audio & subtitles: {} ", self.title)
        };
        let block = Block::bordered()
            .border_type(BorderType::Thick)
            .border_style(Style::new().fg(ACCENT))
            .title(Span::styled(
                title,
                Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
            ))
            .title_bottom(Line::styled(
                " Tab/←/→ switch list · ↑/↓ choose ",
                Style::new().fg(Color::Gray),
            ));
        let inner = block.inner(dialog);
        frame.render_widget(block, dialog);
        self.hits.push(dialog, PickerTarget::Dialog);

        let [lists, _, buttons] = Layout::vertical([
            Constraint::Min(3),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(inner);
        let [audio_area, subtitle_area] =
            Layout::horizontal([Constraint::Fill(1), Constraint::Fill(1)]).areas(lists);
        self.render_list(frame, PickerList::Audio, &audio_labels, audio_area);
        self.render_list(
            frame,
            PickerList::Subtitles,
            &subtitle_labels,
            subtitle_area,
        );
        self.render_buttons(frame, buttons);
    }

    fn render_list(&mut self, frame: &mut Frame, list: PickerList, labels: &[String], area: Rect) {
        let focused = self.focus == list;
        let name = match list {
            PickerList::Audio => "Audio",
            PickerList::Subtitles => "Subtitles",
        };
        let (style, border, marker) = if focused {
            (
                Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
                BorderType::Thick,
                "▶ ",
            )
        } else {
            (Style::new().fg(Color::DarkGray), BorderType::Plain, "")
        };
        let block = Block::bordered()
            .border_type(border)
            .border_style(style)
            .title(Span::styled(format!(" {marker}{name} "), style));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        self.hits.push(area, PickerTarget::List(list));

        let height = inner.height as usize;
        let selected = self.selected_row(list);
        let offset = match list {
            PickerList::Audio => &mut self.audio_offset,
            PickerList::Subtitles => &mut self.subtitle_offset,
        };
        *offset = visible_offset(*offset, selected, height, labels.len());
        let offset = *offset;
        if labels.is_empty() {
            frame.render_widget(
                Paragraph::new(Line::styled(" (none)", Style::new().fg(Color::DarkGray))),
                inner,
            );
            return;
        }
        for (i, label) in labels.iter().enumerate().skip(offset).take(height) {
            let rect = Rect::new(inner.x, inner.y + (i - offset) as u16, inner.width, 1);
            let is_selected = i == selected;
            let row_style = match (is_selected, focused) {
                (true, true) => Style::new()
                    .fg(Color::Black)
                    .bg(ACCENT)
                    .add_modifier(Modifier::BOLD),
                (true, false) => Style::new().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
                _ => Style::new(),
            };
            let mark = if is_selected { "● " } else { "  " };
            frame.render_widget(
                Paragraph::new(Line::from(format!("{mark}{label}"))).style(row_style),
                rect,
            );
            self.hits.push(rect, PickerTarget::Row(list, i));
        }
    }

    fn render_buttons(&mut self, frame: &mut Frame, area: Rect) {
        let total = (PLAY_LABEL.chars().count() + 2 + CANCEL_LABEL.chars().count()) as u16;
        let mut x = area.x + area.width.saturating_sub(total) / 2;
        let right = area.x + area.width;
        for (button, label) in [
            (PickerButton::Play, PLAY_LABEL),
            (PickerButton::Cancel, CANCEL_LABEL),
        ] {
            let width = (Span::raw(label).width() as u16).min(right.saturating_sub(x));
            if width == 0 {
                break;
            }
            let rect = Rect::new(x, area.y, width, 1);
            let style = match button {
                PickerButton::Play => Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
                PickerButton::Cancel => Style::new().fg(Color::Gray),
            };
            frame.render_widget(Paragraph::new(Span::styled(label, style)), rect);
            self.hits.push(rect, PickerTarget::Button(button));
            x = x.saturating_add(width + 2);
        }
    }
}

/// Position of the track with Jellyfin index `index` in `tracks`.
fn position(tracks: &[Track], index: Option<i32>) -> Option<usize> {
    let index = index.filter(|i| *i >= 0)?;
    tracks.iter().position(|t| t.index == index)
}

/// Keep `selected` visible in a window of `height` rows.
fn visible_offset(offset: usize, selected: usize, height: usize, len: usize) -> usize {
    if height == 0 {
        return 0;
    }
    let offset = if selected < offset {
        selected
    } else if selected >= offset + height {
        selected + 1 - height
    } else {
        offset
    };
    offset.min(len.saturating_sub(height))
}

/// A row label like `English · AC3 5.1 (default)` or `French · SRT (external)`.
pub fn track_label(track: &Track) -> String {
    let language = track
        .language
        .as_deref()
        .map(language_name)
        .or_else(|| track.title.clone())
        .or_else(|| track.display_title.clone())
        .unwrap_or_else(|| format!("Track {}", track.index));
    let mut format = Vec::new();
    if let Some(codec) = track.codec.as_deref() {
        format.push(codec_name(codec));
    }
    if let Some(layout) = channels(track) {
        format.push(layout);
    }
    let mut label = language.clone();
    if !format.is_empty() {
        label.push_str(" · ");
        label.push_str(&format.join(" "));
    }
    if let Some(title) = &track.title
        && track.language.is_some()
        && *title != language
    {
        label.push_str(" · ");
        label.push_str(title);
    }
    let flags: Vec<&str> = [
        (track.is_default, "default"),
        (track.is_forced, "forced"),
        (track.is_external, "external"),
    ]
    .into_iter()
    .filter_map(|(on, name)| on.then_some(name))
    .collect();
    if !flags.is_empty() {
        label.push_str(&format!(" ({})", flags.join(", ")));
    }
    label
}

fn channels(track: &Track) -> Option<String> {
    if let Some(layout) = track.channel_layout.as_deref() {
        // `5.1(side)` → `5.1`
        let layout = layout.split('(').next().unwrap_or(layout).trim();
        return Some(match layout.to_ascii_lowercase().as_str() {
            "stereo" => "Stereo".into(),
            "mono" => "Mono".into(),
            _ => layout.to_string(),
        });
    }
    Some(
        match track.channels? {
            1 => "Mono",
            2 => "Stereo",
            6 => "5.1",
            8 => "7.1",
            _ => return None,
        }
        .to_string(),
    )
}

/// A readable codec name.
pub fn codec_name(codec: &str) -> String {
    match codec.to_ascii_lowercase().as_str() {
        "eac3" => "E-AC3".into(),
        "truehd" => "TrueHD".into(),
        "opus" => "Opus".into(),
        "vorbis" => "Vorbis".into(),
        "subrip" | "srt" => "SRT".into(),
        "webvtt" | "vtt" => "VTT".into(),
        "pgssub" | "pgs" => "PGS".into(),
        "dvd_subtitle" | "dvdsub" => "VobSub".into(),
        "dvb_subtitle" | "dvbsub" => "DVB".into(),
        "mov_text" => "TX3G".into(),
        other => other.to_ascii_uppercase(),
    }
}

/// English name of an ISO 639-2 (or 639-1) language code; the code itself
/// (capitalised) when unknown.
pub fn language_name(code: &str) -> String {
    let name = match code.to_ascii_lowercase().as_str() {
        "eng" | "en" => "English",
        "fre" | "fra" | "fr" => "French",
        "ger" | "deu" | "de" => "German",
        "spa" | "es" => "Spanish",
        "ita" | "it" => "Italian",
        "por" | "pt" => "Portuguese",
        "dut" | "nld" | "nl" => "Dutch",
        "swe" | "sv" => "Swedish",
        "nor" | "nob" | "nno" | "no" => "Norwegian",
        "dan" | "da" => "Danish",
        "fin" | "fi" => "Finnish",
        "pol" | "pl" => "Polish",
        "cze" | "ces" | "cs" => "Czech",
        "hun" | "hu" => "Hungarian",
        "gre" | "ell" | "el" => "Greek",
        "tur" | "tr" => "Turkish",
        "rus" | "ru" => "Russian",
        "ukr" | "uk" => "Ukrainian",
        "ara" | "ar" => "Arabic",
        "heb" | "he" => "Hebrew",
        "hin" | "hi" => "Hindi",
        "jpn" | "ja" => "Japanese",
        "kor" | "ko" => "Korean",
        "chi" | "zho" | "zh" => "Chinese",
        "tha" | "th" => "Thai",
        "vie" | "vi" => "Vietnamese",
        "ind" | "id" => "Indonesian",
        "rum" | "ron" | "ro" => "Romanian",
        "bul" | "bg" => "Bulgarian",
        "hrv" | "hr" => "Croatian",
        "srp" | "sr" => "Serbian",
        "slv" | "sl" => "Slovenian",
        "slo" | "slk" | "sk" => "Slovak",
        "cat" | "ca" => "Catalan",
        "ice" | "isl" | "is" => "Icelandic",
        "und" => "Undetermined",
        _ => {
            let mut chars = code.chars();
            return match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => "Unknown".into(),
            };
        }
    };
    name.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::KeyEvent;

    fn track(index: i32, language: &str, codec: &str) -> Track {
        Track {
            index,
            language: Some(language.into()),
            codec: Some(codec.into()),
            ..Default::default()
        }
    }

    fn choices() -> TrackChoices {
        TrackChoices {
            media_source_id: Some("src1".into()),
            audio: vec![
                Track {
                    is_default: true,
                    channel_layout: Some("5.1".into()),
                    ..track(1, "eng", "ac3")
                },
                Track {
                    channels: Some(2),
                    ..track(2, "fre", "aac")
                },
                Track {
                    title: Some("Commentary".into()),
                    channel_layout: Some("stereo".into()),
                    ..track(3, "eng", "aac")
                },
            ],
            subtitles: vec![
                track(4, "eng", "subrip"),
                Track {
                    is_forced: true,
                    ..track(5, "fre", "ass")
                },
                Track {
                    is_external: true,
                    ..track(6, "fre", "subrip")
                },
            ],
            default_audio_index: None,
            default_subtitle_index: None,
        }
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn draw(picker: &mut TrackPicker, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| picker.render(f, f.area())).unwrap();
        let buffer = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                out.push_str(buffer[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn labels() {
        let c = choices();
        assert_eq!(track_label(&c.audio[0]), "English · AC3 5.1 (default)");
        assert_eq!(track_label(&c.audio[1]), "French · AAC Stereo");
        assert_eq!(
            track_label(&c.audio[2]),
            "English · AAC Stereo · Commentary"
        );
        assert_eq!(track_label(&c.subtitles[0]), "English · SRT");
        assert_eq!(track_label(&c.subtitles[1]), "French · ASS (forced)");
        assert_eq!(track_label(&c.subtitles[2]), "French · SRT (external)");
        assert_eq!(
            track_label(&Track {
                index: 9,
                ..Default::default()
            }),
            "Track 9"
        );
        assert_eq!(language_name("tlh"), "Tlh");
        assert_eq!(codec_name("dts"), "DTS");
        assert_eq!(
            channels(&Track {
                channel_layout: Some("5.1(side)".into()),
                ..Default::default()
            })
            .as_deref(),
            Some("5.1")
        );
    }

    #[test]
    fn preselects_defaults() {
        let p = TrackPicker::new(&choices());
        assert_eq!(p.focus(), PickerList::Audio);
        assert_eq!(p.selected_audio(), Some(1)); // marked default
        assert_eq!(p.selected_subtitle(), Some(SUBTITLES_OFF));
        // The server's defaults win over the flags.
        let mut c = choices();
        c.default_audio_index = Some(2);
        c.default_subtitle_index = Some(5);
        let p = TrackPicker::new(&c);
        assert_eq!(p.selected_audio(), Some(2));
        assert_eq!(p.selected_subtitle(), Some(5));
        // -1 from the server means none; a default-flagged subtitle is used.
        let mut c = choices();
        c.default_subtitle_index = Some(-1);
        c.subtitles[2].is_default = true;
        assert_eq!(TrackPicker::new(&c).selected_subtitle(), Some(6));
        // A current choice wins.
        let p = TrackPicker::new(&choices()).with_current(Some(3), Some(4));
        assert_eq!(
            p.play(),
            PickerOutcome::Play {
                audio: Some(3),
                subtitle: Some(4)
            }
        );
        let p = TrackPicker::new(&c).with_current(Some(99), Some(-1));
        assert_eq!(p.selected_audio(), Some(1));
        assert_eq!(p.selected_subtitle(), Some(SUBTITLES_OFF));
    }

    #[test]
    fn keyboard_navigation_and_outcomes() {
        let mut p = TrackPicker::new(&choices());
        assert_eq!(p.handle_key(key(KeyCode::Down)), None);
        assert_eq!(p.selected_audio(), Some(2));
        p.handle_key(key(KeyCode::Char('j')));
        p.handle_key(key(KeyCode::Down)); // clamped at the end
        assert_eq!(p.selected_audio(), Some(3));
        p.handle_key(key(KeyCode::Home));
        assert_eq!(p.selected_audio(), Some(1));
        p.handle_key(key(KeyCode::Tab));
        assert_eq!(p.focus(), PickerList::Subtitles);
        p.handle_key(key(KeyCode::Down));
        p.handle_key(key(KeyCode::Down));
        assert_eq!(p.selected_subtitle(), Some(5));
        p.handle_key(key(KeyCode::Up));
        assert_eq!(p.selected_subtitle(), Some(4));
        p.handle_key(key(KeyCode::End));
        assert_eq!(p.selected_subtitle(), Some(6));
        p.handle_key(key(KeyCode::Left));
        assert_eq!(p.focus(), PickerList::Audio);
        p.handle_key(key(KeyCode::Right));
        assert_eq!(p.focus(), PickerList::Subtitles);
        p.handle_key(key(KeyCode::BackTab));
        assert_eq!(p.focus(), PickerList::Audio);
        // the selection of the other list is kept
        assert_eq!(p.selected_row(PickerList::Subtitles), 3);
        assert_eq!(
            p.handle_key(key(KeyCode::Enter)),
            Some(PickerOutcome::Play {
                audio: Some(1),
                subtitle: Some(6)
            })
        );
        assert_eq!(p.handle_key(key(KeyCode::Esc)), Some(PickerOutcome::Cancel));
        assert_eq!(
            p.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Some(PickerOutcome::Cancel)
        );
        assert_eq!(p.handle_key(key(KeyCode::Char('z'))), None);
    }

    #[test]
    fn without_streams() {
        let mut p = TrackPicker::new(&TrackChoices::default());
        // No audio rows: the subtitle list (just "Off") has the focus, and
        // the empty list can't be focused.
        assert_eq!(p.focus(), PickerList::Subtitles);
        p.handle_key(key(KeyCode::Down));
        p.handle_key(key(KeyCode::Tab));
        assert_eq!(p.focus(), PickerList::Subtitles);
        assert_eq!(
            p.play(),
            PickerOutcome::Play {
                audio: None,
                subtitle: None
            }
        );
        let screen = draw(&mut p, 80, 20);
        assert!(screen.contains("(none)"), "{screen}");
    }

    #[test]
    fn renders_both_lists_and_buttons() {
        let mut p = TrackPicker::new(&choices()).with_title("Example");
        let screen = draw(&mut p, 100, 24);
        for text in [
            "Audio & subtitles: Example",
            "Audio",
            "Subtitles",
            "English · AC3 5.1 (default)",
            "French · SRT (external)",
            "Off",
            PLAY_LABEL,
            CANCEL_LABEL,
        ] {
            assert!(screen.contains(text), "missing {text:?}:\n{screen}");
        }
        // Only the focused list shows the focus marker.
        assert!(screen.contains("▶ Audio"), "{screen}");
        assert!(!screen.contains("▶ Subtitles"), "{screen}");
    }

    #[test]
    fn mouse_clicks() {
        let mut p = TrackPicker::new(&choices());
        draw(&mut p, 100, 24);
        let rect = |p: &TrackPicker, t| p.hits.rect_of(t).unwrap();

        // Clicking a subtitle row focuses the list and selects it.
        let r = rect(&p, PickerTarget::Row(PickerList::Subtitles, 2));
        assert_eq!(p.click(r.x + 1, r.y), None);
        assert_eq!(p.focus(), PickerList::Subtitles);
        assert_eq!(p.selected_subtitle(), Some(5));
        let r = rect(&p, PickerTarget::Row(PickerList::Audio, 2));
        assert_eq!(p.click(r.x + 3, r.y), None);
        assert_eq!(p.selected_audio(), Some(3));
        assert_eq!(p.focus(), PickerList::Audio);

        // The wheel moves the list under the pointer.
        let r = rect(&p, PickerTarget::List(PickerList::Subtitles));
        p.scroll(r.x, r.y, true);
        assert_eq!(p.selected_subtitle(), Some(6));

        // Buttons.
        let play = rect(&p, PickerTarget::Button(PickerButton::Play));
        assert_eq!(
            p.click(play.x, play.y),
            Some(PickerOutcome::Play {
                audio: Some(3),
                subtitle: Some(6)
            })
        );
        let cancel = rect(&p, PickerTarget::Button(PickerButton::Cancel));
        assert_eq!(
            p.click(cancel.x + cancel.width - 1, cancel.y),
            Some(PickerOutcome::Cancel)
        );
        // Inside the dialog but on nothing: no outcome. Outside: not ours.
        let dialog = rect(&p, PickerTarget::Dialog);
        assert!(p.contains(dialog.x, dialog.y));
        assert_eq!(p.click(dialog.x, dialog.y), None);
        assert!(!p.contains(0, 0));
        assert_eq!(p.click(0, 0), None);

        // Double-clicking a row plays it.
        let r = rect(&p, PickerTarget::Row(PickerList::Subtitles, 0));
        assert_eq!(
            p.double_click(r.x, r.y),
            Some(PickerOutcome::Play {
                audio: Some(3),
                subtitle: Some(SUBTITLES_OFF)
            })
        );
    }

    #[test]
    fn long_lists_scroll_to_the_selection() {
        let mut c = choices();
        c.subtitles = (10..40).map(|i| track(i, "eng", "subrip")).collect();
        let mut p = TrackPicker::new(&c).with_current(None, Some(39));
        let screen = draw(&mut p, 100, 16);
        assert!(
            p.hits
                .rect_of(PickerTarget::Row(PickerList::Subtitles, 30))
                .is_some()
        );
        assert!(
            p.hits
                .rect_of(PickerTarget::Row(PickerList::Subtitles, 0))
                .is_none()
        );
        assert!(screen.contains("● English · SRT"), "{screen}");
        assert_eq!(visible_offset(0, 5, 3, 10), 3);
        assert_eq!(visible_offset(4, 1, 3, 10), 1);
        assert_eq!(visible_offset(9, 9, 3, 10), 7);
        assert_eq!(visible_offset(2, 0, 0, 10), 0);
    }

    #[test]
    fn tiny_terminal_does_not_panic() {
        let mut p = TrackPicker::new(&choices());
        for (w, h) in [(1, 1), (10, 3), (30, 6), (44, 9)] {
            draw(&mut p, w, h);
        }
    }
}
