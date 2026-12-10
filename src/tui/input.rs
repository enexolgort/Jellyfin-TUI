//! Translate terminal input (keys, mouse) into [`Action`]s.

use super::action::{Action, Button, LinkFrom, Pane, PlayerButton, SEEK_STEP, ViewerButton};
use super::app::TextKey;
use super::hit::{ClickTracker, HitMap};
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use std::time::Instant;

/// Clickable elements recorded by the renderer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// The list pane as a whole (border, empty space).
    List,
    /// A list row, by item index.
    ListRow(usize),
    /// The details pane (text area).
    Details,
    /// An action-bar button.
    Button(Button),
    /// The help overlay (covers the whole screen while shown).
    Help,
    /// A player-bar button.
    PlayerButton(PlayerButton),
    /// The progress bar of the player (click to seek).
    Progress,
    /// The photo viewer (covers the whole screen while open).
    Viewer,
    /// A photo-viewer button.
    ViewerButton(ViewerButton),
    /// The search button in the header.
    SearchButton,
    /// The sort button on the list pane.
    SortButton,
    /// An artist name (details pane or player bar): opens the artist.
    ArtistLink(LinkFrom),
    /// A track title or album name: opens the album.
    AlbumLink(LinkFrom),
    /// The filter button on the list pane.
    FilterButton,
}

impl Target {
    fn pane(self) -> Option<Pane> {
        match self {
            Target::List | Target::ListRow(_) => Some(Pane::List),
            Target::Details | Target::Button(_) => Some(Pane::Details),
            // the wheel over the photo viewer steps through photos
            Target::Viewer | Target::ViewerButton(_) => Some(Pane::List),
            Target::SortButton | Target::FilterButton => Some(Pane::List),
            Target::ArtistLink(LinkFrom::Selected) | Target::AlbumLink(LinkFrom::Selected) => {
                Some(Pane::Details)
            }
            Target::ArtistLink(LinkFrom::Playing) | Target::AlbumLink(LinkFrom::Playing) => None,
            Target::Help | Target::PlayerButton(_) | Target::Progress | Target::SearchButton => {
                None
            }
        }
    }
}

/// Every key binding, as shown in the help overlay. Keep in sync with [`key_to_action`]
/// (a test checks that each listed key maps to an action).
pub const BINDINGS: &[(&str, &str)] = &[
    ("↑ / k", "move up"),
    ("↓ / j", "move down"),
    ("PgUp / PgDn", "page up / down"),
    ("g / Home", "first item"),
    ("G / End", "last item"),
    ("Enter / → / l", "open (Enter/Space press a focused button)"),
    ("Backspace / Esc / ← / h", "back (Esc closes help first)"),
    ("Tab / Shift+Tab", "cycle focus: list, buttons"),
    ("a", "go to the artist (selected or playing track)"),
    ("A", "go to the album, with the track selected"),
    ("o", "sort the list (name, date added, rating…)"),
    ("F", "filter the list (unplayed, favorites, genre)"),
    ("p", "play (resumes where you left off)"),
    ("P", "play from the start"),
    ("t", "choose audio / subtitles, then play"),
    ("w", "mark played / unplayed"),
    ("f", "favorite / unfavorite"),
    ("x", "pause / resume playback"),
    ("[ / ]", "seek back / forward 10 s"),
    ("n", "next in queue (or next episode)"),
    ("b", "previous (restarts if past 5 s)"),
    ("s", "stop playback, clear the queue"),
    ("S", "shuffle on / off"),
    ("R", "repeat: off → all → one"),
    ("/", "search (Enter searches, Esc cancels)"),
    ("r", "reload list"),
    ("← / →", "photo viewer: previous / next photo (Esc closes)"),
    ("?", "toggle this help"),
    ("q / Ctrl+C", "quit"),
    (
        "mouse",
        "click selects, double-click opens, wheel scrolls, click progress to seek",
    ),
];

/// Map a key press to an action. Shift is ignored for characters (`G`, `?`).
pub fn key_to_action(key: KeyEvent) -> Option<Action> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    if let KeyCode::Char(c) = key.code {
        if ctrl {
            return matches!(c, 'c' | 'C').then_some(Action::Quit);
        }
        if alt {
            return None;
        }
        return match c {
            'k' => Some(Action::Up),
            'j' => Some(Action::Down),
            'g' => Some(Action::Home),
            'G' => Some(Action::End),
            'l' => Some(Action::Open),
            'h' => Some(Action::Back),
            ' ' => Some(Action::Activate),
            'p' => Some(Action::Play),
            'P' => Some(Action::PlayFromStart),
            'S' => Some(Action::ToggleShuffle),
            'R' => Some(Action::CycleRepeat),
            't' => Some(Action::ChooseTracks),
            'w' => Some(Action::TogglePlayed),
            'f' => Some(Action::ToggleFavorite),
            'x' => Some(Action::TogglePause),
            '[' => Some(Action::SeekBy(-SEEK_STEP)),
            ']' => Some(Action::SeekBy(SEEK_STEP)),
            'n' => Some(Action::Next),
            'b' => Some(Action::Previous),
            's' => Some(Action::Stop),
            '/' => Some(Action::Search),
            'o' => Some(Action::SortMenu),
            'a' => Some(Action::GoToArtist(None)),
            'A' => Some(Action::GoToAlbum(None)),
            'F' => Some(Action::FilterMenu),
            'r' => Some(Action::Refresh),
            '?' => Some(Action::Help),
            'q' => Some(Action::Quit),
            _ => None,
        };
    }
    Some(match key.code {
        KeyCode::Up => Action::Up,
        KeyCode::Down => Action::Down,
        KeyCode::PageUp => Action::PageUp,
        KeyCode::PageDown => Action::PageDown,
        KeyCode::Home => Action::Home,
        KeyCode::End => Action::End,
        KeyCode::Enter => Action::Activate,
        KeyCode::Right => Action::Open,
        KeyCode::Left | KeyCode::Backspace | KeyCode::Esc => Action::Back,
        KeyCode::Tab => Action::FocusNext,
        KeyCode::BackTab => Action::FocusPrev,
        KeyCode::F(1) => Action::Help,
        KeyCode::F(5) => Action::Refresh,
        _ => return None,
    })
}

/// Keys while the search box is open: text editing only.
pub fn text_key(key: KeyEvent) -> Option<TextKey> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Char('w' | 'h') if ctrl => Some(TextKey::DeleteWord),
        KeyCode::Char('c') if ctrl => Some(TextKey::Esc),
        KeyCode::Backspace if ctrl || key.modifiers.contains(KeyModifiers::ALT) => {
            Some(TextKey::DeleteWord)
        }
        KeyCode::Char(c) if !ctrl => Some(TextKey::Char(c)),
        KeyCode::Backspace => Some(TextKey::Backspace),
        KeyCode::Enter => Some(TextKey::Enter),
        KeyCode::Esc => Some(TextKey::Esc),
        _ => None,
    }
}

/// Keys while the photo viewer is open: ←/→ (and h/l) step through photos
/// instead of going back / opening.
pub fn viewer_key_to_action(key: KeyEvent) -> Option<Action> {
    if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT {
        match key.code {
            KeyCode::Left | KeyCode::Char('h') => return Some(Action::Previous),
            KeyCode::Right | KeyCode::Char('l') => return Some(Action::Next),
            _ => {}
        }
    }
    key_to_action(key)
}

/// Map a mouse event to an action using the hit map of the last render.
pub fn mouse_to_action(
    event: MouseEvent,
    hits: &HitMap<Target>,
    clicks: &mut ClickTracker<Target>,
    now: Instant,
) -> Option<Action> {
    let target = hits.at(event.column, event.row);
    match event.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            let target = target?;
            let double = clicks.click(target, now);
            Some(match target {
                Target::ListRow(i) if double => Action::OpenRow(i),
                Target::ListRow(i) => Action::Select(i),
                Target::List => Action::FocusList,
                Target::Button(b) => Action::Press(b),
                Target::Help => Action::Back,
                Target::PlayerButton(b) => Action::PressPlayer(b),
                Target::ViewerButton(b) => Action::PressViewer(b),
                Target::Viewer => return None,
                Target::SearchButton => Action::Search,
                Target::SortButton => Action::SortMenu,
                Target::ArtistLink(from) => Action::GoToArtist(Some(from)),
                Target::AlbumLink(from) => Action::GoToAlbum(Some(from)),
                Target::FilterButton => Action::FilterMenu,
                Target::Progress => {
                    let rect = hits.rect_of(Target::Progress)?;
                    let offset = u32::from(event.column.saturating_sub(rect.x));
                    let width = u32::from(rect.width.max(1));
                    Action::SeekToPermille((offset * 1000 / width).min(1000) as u16)
                }
                Target::Details => return None,
            })
        }
        MouseEventKind::ScrollUp => target?.pane().map(Action::ScrollUp),
        MouseEventKind::ScrollDown => target?.pane().map(Action::ScrollDown),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::hit::DOUBLE_CLICK;
    use ratatui::layout::Rect;
    use std::time::Duration;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn keys_map_to_actions() {
        let cases = [
            (key(KeyCode::Char('j')), Action::Down),
            (key(KeyCode::Down), Action::Down),
            (key(KeyCode::Char('k')), Action::Up),
            (key(KeyCode::Up), Action::Up),
            (key(KeyCode::Enter), Action::Activate),
            (key(KeyCode::Char(' ')), Action::Activate),
            (key(KeyCode::Backspace), Action::Back),
            (key(KeyCode::Esc), Action::Back),
            (key(KeyCode::Tab), Action::FocusNext),
            (
                KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
                Action::FocusPrev,
            ),
            (key(KeyCode::Char('g')), Action::Home),
            (
                KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT),
                Action::End,
            ),
            (key(KeyCode::PageDown), Action::PageDown),
            (key(KeyCode::PageUp), Action::PageUp),
            (key(KeyCode::Char('p')), Action::Play),
            (key(KeyCode::Char('w')), Action::TogglePlayed),
            (key(KeyCode::Char('f')), Action::ToggleFavorite),
            (
                KeyEvent::new(KeyCode::Char('?'), KeyModifiers::SHIFT),
                Action::Help,
            ),
            (key(KeyCode::Char('q')), Action::Quit),
            (
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                Action::Quit,
            ),
        ];
        for (k, expected) in cases {
            assert_eq!(key_to_action(k), Some(expected), "{k:?}");
        }
        assert_eq!(key_to_action(key(KeyCode::Char('z'))), None);
        let player = [
            ('x', Action::TogglePause),
            ('[', Action::SeekBy(-10)),
            (']', Action::SeekBy(10)),
            ('n', Action::Next),
            ('b', Action::Previous),
            ('s', Action::Stop),
        ];
        for (c, expected) in player {
            assert_eq!(key_to_action(key(KeyCode::Char(c))), Some(expected), "{c}");
        }
        assert_eq!(
            key_to_action(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL)),
            None
        );
    }

    #[test]
    fn help_lists_single_character_keys_that_work() {
        for (keys, _) in BINDINGS {
            for k in keys.split(" / ") {
                let mut chars = k.chars();
                if let (Some(c), None) = (chars.next(), chars.next())
                    && c.is_ascii_graphic()
                {
                    assert!(key_to_action(key(KeyCode::Char(c))).is_some(), "{c}");
                }
            }
        }
    }

    fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    fn sample_hits() -> HitMap<Target> {
        let mut hits = HitMap::default();
        hits.push(Rect::new(0, 1, 30, 20), Target::List);
        hits.push(Rect::new(1, 2, 28, 1), Target::ListRow(0));
        hits.push(Rect::new(1, 3, 28, 1), Target::ListRow(1));
        hits.push(Rect::new(30, 1, 50, 16), Target::Details);
        hits.push(Rect::new(31, 18, 12, 1), Target::Button(Button::Play));
        hits
    }

    #[test]
    fn mouse_clicks_map_to_actions() {
        let hits = sample_hits();
        let mut clicks = ClickTracker::new(DOUBLE_CLICK);
        let t0 = Instant::now();
        let left = MouseEventKind::Down(MouseButton::Left);
        let at = |ms| t0 + Duration::from_millis(ms);

        assert_eq!(
            mouse_to_action(mouse(left, 5, 3), &hits, &mut clicks, at(0)),
            Some(Action::Select(1))
        );
        assert_eq!(
            mouse_to_action(mouse(left, 10, 3), &hits, &mut clicks, at(200)),
            Some(Action::OpenRow(1))
        );
        // different rows never form a double-click
        assert_eq!(
            mouse_to_action(mouse(left, 5, 2), &hits, &mut clicks, at(1000)),
            Some(Action::Select(0))
        );
        assert_eq!(
            mouse_to_action(mouse(left, 5, 3), &hits, &mut clicks, at(1100)),
            Some(Action::Select(1))
        );
        assert_eq!(
            mouse_to_action(mouse(left, 32, 18), &hits, &mut clicks, at(2000)),
            Some(Action::Press(Button::Play))
        );
        assert_eq!(
            mouse_to_action(mouse(left, 5, 15), &hits, &mut clicks, at(3000)),
            Some(Action::FocusList)
        );
        assert_eq!(
            mouse_to_action(mouse(left, 40, 5), &hits, &mut clicks, at(4000)),
            None
        );
        assert_eq!(
            mouse_to_action(mouse(left, 200, 200), &hits, &mut clicks, at(5000)),
            None
        );
        let right = MouseEventKind::Down(MouseButton::Right);
        assert_eq!(
            mouse_to_action(mouse(right, 5, 3), &hits, &mut clicks, at(6000)),
            None
        );
    }

    #[test]
    fn scroll_wheel_targets_pane_under_pointer() {
        let hits = sample_hits();
        let mut clicks = ClickTracker::new(DOUBLE_CLICK);
        let now = Instant::now();
        assert_eq!(
            mouse_to_action(
                mouse(MouseEventKind::ScrollDown, 5, 3),
                &hits,
                &mut clicks,
                now
            ),
            Some(Action::ScrollDown(Pane::List))
        );
        assert_eq!(
            mouse_to_action(
                mouse(MouseEventKind::ScrollUp, 40, 5),
                &hits,
                &mut clicks,
                now
            ),
            Some(Action::ScrollUp(Pane::Details))
        );
        assert_eq!(
            mouse_to_action(
                mouse(MouseEventKind::ScrollUp, 200, 5),
                &hits,
                &mut clicks,
                now
            ),
            None
        );
    }

    #[test]
    fn click_on_help_overlay_closes_it() {
        let mut hits = sample_hits();
        hits.push(Rect::new(0, 0, 100, 30), Target::Help);
        let mut clicks = ClickTracker::new(DOUBLE_CLICK);
        let left = MouseEventKind::Down(MouseButton::Left);
        assert_eq!(
            mouse_to_action(mouse(left, 5, 3), &hits, &mut clicks, Instant::now()),
            Some(Action::Back)
        );
    }

    #[test]
    fn clicking_the_progress_bar_seeks_proportionally() {
        let mut hits = HitMap::default();
        hits.push(Rect::new(10, 20, 100, 1), Target::Progress);
        hits.push(
            Rect::new(10, 21, 10, 1),
            Target::PlayerButton(PlayerButton::Next),
        );
        let mut clicks = ClickTracker::new(DOUBLE_CLICK);
        let left = MouseEventKind::Down(MouseButton::Left);
        let now = Instant::now();
        assert_eq!(
            mouse_to_action(mouse(left, 35, 20), &hits, &mut clicks, now),
            Some(Action::SeekToPermille(250))
        );
        assert_eq!(
            mouse_to_action(mouse(left, 12, 21), &hits, &mut clicks, now),
            Some(Action::PressPlayer(PlayerButton::Next))
        );
    }

    #[test]
    fn viewer_arrows_step_through_photos() {
        assert_eq!(
            viewer_key_to_action(key(KeyCode::Left)),
            Some(Action::Previous)
        );
        assert_eq!(
            viewer_key_to_action(key(KeyCode::Right)),
            Some(Action::Next)
        );
        assert_eq!(
            viewer_key_to_action(key(KeyCode::Char('l'))),
            Some(Action::Next)
        );
        assert_eq!(viewer_key_to_action(key(KeyCode::Esc)), Some(Action::Back));
    }

    #[test]
    fn search_keys_and_button() {
        assert_eq!(key_to_action(key(KeyCode::Char('/'))), Some(Action::Search));
        assert_eq!(text_key(key(KeyCode::Char('q'))), Some(TextKey::Char('q')));
        assert_eq!(text_key(key(KeyCode::Enter)), Some(TextKey::Enter));
        assert_eq!(text_key(key(KeyCode::Esc)), Some(TextKey::Esc));
        assert_eq!(
            text_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL)),
            Some(TextKey::DeleteWord)
        );
        let mut hits = HitMap::default();
        hits.push(Rect::new(90, 0, 12, 1), Target::SearchButton);
        let mut clicks = ClickTracker::new(DOUBLE_CLICK);
        assert_eq!(
            mouse_to_action(
                mouse(MouseEventKind::Down(MouseButton::Left), 95, 0),
                &hits,
                &mut clicks,
                Instant::now()
            ),
            Some(Action::Search)
        );
    }
}
