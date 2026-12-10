//! Translate terminal input (keys, mouse) into [`Action`]s.

use super::action::{Action, Button, LinkFrom, Pane, PlayerButton, ViewerButton};
use super::app::TextKey;
use super::hit::{ClickTracker, HitMap};
use super::keymap::{Command, KeyMap};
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
    /// The genres button on the list pane.
    GenresButton,
    /// A genre name in the details pane (which item, which genre).
    GenreLink(LinkFrom, usize),
}

impl Target {
    fn pane(self) -> Option<Pane> {
        match self {
            Target::List | Target::ListRow(_) => Some(Pane::List),
            Target::Details | Target::Button(_) => Some(Pane::Details),
            // the wheel over the photo viewer steps through photos
            Target::Viewer | Target::ViewerButton(_) => Some(Pane::List),
            Target::SortButton | Target::FilterButton | Target::GenresButton => Some(Pane::List),
            Target::ArtistLink(LinkFrom::Selected)
            | Target::AlbumLink(LinkFrom::Selected)
            | Target::GenreLink(LinkFrom::Selected, _) => Some(Pane::Details),
            Target::ArtistLink(LinkFrom::Playing)
            | Target::AlbumLink(LinkFrom::Playing)
            | Target::GenreLink(LinkFrom::Playing, _) => None,
            // the wheel over the help scrolls it
            Target::Help => Some(Pane::List),
            Target::PlayerButton(_) | Target::Progress | Target::SearchButton => None,
        }
    }
}

/// The help overlay: which commands (their keys joined) do what.
const HELP: &[(&[Command], &str)] = &[
    (&[Command::Up], "move up"),
    (&[Command::Down], "move down"),
    (&[Command::PageUp, Command::PageDown], "page up / down"),
    (&[Command::First], "first item"),
    (&[Command::Last], "last item"),
    (&[Command::Open], "open the selected item"),
    (&[Command::Activate], "open, or press the focused button"),
    (&[Command::Back], "back (closes help first)"),
    (
        &[Command::FocusNext, Command::FocusPrev],
        "cycle focus: list, buttons",
    ),
    (
        &[Command::Sort],
        "sort the list (name, date added, rating…)",
    ),
    (
        &[Command::Filter],
        "filter the list (unplayed, favorites, genre)",
    ),
    (
        &[Command::GoToArtist],
        "go to the artist (playing track if the player has focus)",
    ),
    (
        &[Command::GoToAlbum],
        "go to the album, with the track selected",
    ),
    (&[Command::Genres], "browse the genres of the library"),
    (
        &[Command::GoToGenre],
        "go to a genre of the selected (or playing) item",
    ),
    (&[Command::Play], "play (resumes where you left off)"),
    (&[Command::PlayFromStart], "play from the start"),
    (&[Command::Tracks], "choose audio / subtitles, then play"),
    (&[Command::MarkPlayed], "mark played / unplayed"),
    (&[Command::Favorite], "favorite / unfavorite"),
    (&[Command::Pause], "pause / resume playback"),
    (
        &[Command::SeekBack, Command::SeekForward],
        "seek back / forward 10 s",
    ),
    (&[Command::Next], "next in queue (or next episode)"),
    (&[Command::Previous], "previous (restarts if past 5 s)"),
    (&[Command::Stop], "stop playback, clear the queue"),
    (&[Command::Shuffle], "shuffle on / off"),
    (&[Command::Repeat], "repeat: off → all → one"),
    (&[Command::Search], "search (Enter searches, Esc cancels)"),
    (&[Command::Refresh], "reload list"),
    (&[Command::Help], "toggle this help"),
];

/// Every key binding as shown in the help overlay: (keys, what they do).
pub fn help_lines(keys: &KeyMap) -> Vec<(String, String)> {
    let mut lines: Vec<(String, String)> = HELP
        .iter()
        .map(|(commands, what)| {
            let shown = commands
                .iter()
                .map(|c| keys.labels(*c))
                .collect::<Vec<_>>()
                .join(" / ");
            (shown, what.to_string())
        })
        .collect();
    lines.insert(
        lines.len() - 1,
        (
            "← / →".into(),
            format!(
                "photo viewer: previous / next photo ({} closes)",
                viewer_close_key(keys)
            ),
        ),
    );
    let mut quit = keys.labels(Command::Quit);
    if !quit.split(" / ").any(|k| k == "Ctrl+C") {
        quit.push_str(" / Ctrl+C");
    }
    lines.push((quit, "quit".into()));
    lines.push((
        "mouse".into(),
        "click selects, double-click opens, wheel scrolls, click progress to seek".into(),
    ));
    lines
}

/// Map a key press to an action with the configured keys (Ctrl+C always quits).
pub fn key_to_action(keys: &KeyMap, key: KeyEvent) -> Option<Action> {
    keys.action(key)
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

/// Keys while the photo viewer is open: ← / → always step through photos (instead
/// of going back / opening), and so do `h` / `l` unless the config binds them to
/// something other than back / open. Every other key works as configured: the
/// keys of `back` and `quit` close the viewer, `help` opens the help, and
/// `next` / `previous` (like the other movement keys) step through photos.
pub fn viewer_key_to_action(keys: &KeyMap, key: KeyEvent) -> Option<Action> {
    let configured = keys.action(key);
    if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT {
        match key.code {
            KeyCode::Left => return Some(Action::Previous),
            KeyCode::Right => return Some(Action::Next),
            KeyCode::Char('h') if matches!(configured, None | Some(Action::Back)) => {
                return Some(Action::Previous);
            }
            KeyCode::Char('l') if matches!(configured, None | Some(Action::Open)) => {
                return Some(Action::Next);
            }
            _ => {}
        }
    }
    configured
}

/// The key shown on the viewer's Close button: the first `back` key the viewer
/// does not take for stepping, else the first `quit` key (which closes it too).
pub fn viewer_close_key(keys: &KeyMap) -> String {
    [Command::Back, Command::Quit]
        .into_iter()
        .flat_map(|c| keys.keys(c).iter().map(move |k| (c, *k)))
        .find(|(c, k)| viewer_key_to_action(keys, k.event()) == Some(c.action()))
        .map_or_else(|| "Ctrl+C".into(), |(_, k)| k.to_string())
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
                Target::GenresButton => Action::BrowseGenres,
                Target::GenreLink(from, i) => Action::GoToGenre(Some(from), Some(i)),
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
            assert_eq!(
                key_to_action(&KeyMap::default(), k),
                Some(expected),
                "{k:?}"
            );
        }
        assert_eq!(
            key_to_action(&KeyMap::default(), key(KeyCode::Char('z'))),
            None
        );
        let player = [
            ('x', Action::TogglePause),
            ('[', Action::SeekBy(-10)),
            (']', Action::SeekBy(10)),
            ('n', Action::Next),
            ('b', Action::Previous),
            ('s', Action::Stop),
        ];
        for (c, expected) in player {
            assert_eq!(
                key_to_action(&KeyMap::default(), key(KeyCode::Char(c))),
                Some(expected),
                "{c}"
            );
        }
        assert_eq!(
            key_to_action(
                &KeyMap::default(),
                KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL)
            ),
            None
        );
    }

    #[test]
    fn help_lists_single_character_keys_that_work() {
        let keys = KeyMap::default();
        for (shown, _) in help_lines(&keys) {
            for k in shown.split(" / ") {
                let mut chars = k.chars();
                if let (Some(c), None) = (chars.next(), chars.next())
                    && c.is_ascii_graphic()
                {
                    assert!(key_to_action(&keys, key(KeyCode::Char(c))).is_some(), "{c}");
                }
            }
        }
    }

    #[test]
    fn help_shows_every_command_with_the_configured_keys() {
        let covered: Vec<Command> = HELP
            .iter()
            .flat_map(|(c, _)| c.iter().copied())
            .chain([Command::Quit])
            .collect();
        for command in Command::all() {
            assert!(covered.contains(&command), "{command:?} missing from help");
        }
        let lines = help_lines(&KeyMap::default());
        let find = |what: &str| {
            lines
                .iter()
                .find(|(_, w)| w.starts_with(what))
                .map(|(k, _)| k.clone())
                .unwrap()
        };
        assert_eq!(find("move up"), "↑ / k");
        assert_eq!(find("back"), "Esc / Backspace / ← / h");
        assert_eq!(find("cycle focus"), "Tab / Shift+Tab");
        assert_eq!(find("page up"), "PgUp / PgDn");
        assert_eq!(find("seek"), "[ / ]");
        assert_eq!(find("quit"), "q / Ctrl+C");

        let custom = KeyMap::from_config(
            &[
                (
                    "quit".to_string(),
                    crate::config::KeyList::One("ctrl+q".into()),
                ),
                (
                    "back".to_string(),
                    crate::config::KeyList::Many(vec!["Left".into(), "Backspace".into()]),
                ),
            ]
            .into_iter()
            .collect(),
        )
        .unwrap();
        let lines = help_lines(&custom);
        assert!(lines.contains(&("Ctrl+Q / Ctrl+C".into(), "quit".into())));
        assert!(lines.contains(&("← / Backspace".into(), "back (closes help first)".into())));
        // ← steps in the photo viewer, so Backspace is what closes it
        assert!(
            lines.iter().any(|(_, w)| w.contains("(Backspace closes)")),
            "{lines:?}"
        );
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
        // the wheel scrolls it
        assert_eq!(
            mouse_to_action(
                mouse(MouseEventKind::ScrollDown, 5, 3),
                &hits,
                &mut clicks,
                Instant::now()
            ),
            Some(Action::ScrollDown(Pane::List))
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
        let keys = KeyMap::default();
        assert_eq!(
            viewer_key_to_action(&keys, key(KeyCode::Left)),
            Some(Action::Previous)
        );
        assert_eq!(
            viewer_key_to_action(&keys, key(KeyCode::Right)),
            Some(Action::Next)
        );
        assert_eq!(
            viewer_key_to_action(&keys, key(KeyCode::Char('l'))),
            Some(Action::Next)
        );
        assert_eq!(
            viewer_key_to_action(&keys, key(KeyCode::Char('h'))),
            Some(Action::Previous)
        );
        assert_eq!(
            viewer_key_to_action(&keys, key(KeyCode::Esc)),
            Some(Action::Back)
        );
        assert_eq!(viewer_close_key(&keys), "Esc");
    }

    #[test]
    fn viewer_follows_rebound_back_quit_and_help() {
        use crate::config::KeyList;
        let keys = KeyMap::from_config(
            &[
                ("back", KeyList::Many(vec!["Left".into(), "z".into()])),
                ("quit", KeyList::One("ctrl+q".into())),
                ("help", KeyList::One("h".into())),
                ("first", KeyList::One("Home".into())),
                ("open", KeyList::One("Right".into())),
                ("last", KeyList::One("l".into())),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
        )
        .unwrap();
        let ev = |c: char| key(KeyCode::Char(c));
        // ← still steps; z (the other back key) closes; Esc is no longer bound
        assert_eq!(
            viewer_key_to_action(&keys, key(KeyCode::Left)),
            Some(Action::Previous)
        );
        assert_eq!(viewer_key_to_action(&keys, ev('z')), Some(Action::Back));
        assert_eq!(viewer_key_to_action(&keys, key(KeyCode::Esc)), None);
        assert_eq!(viewer_close_key(&keys), "z");
        assert_eq!(viewer_key_to_action(&keys, ev('q')), None);
        assert_eq!(
            viewer_key_to_action(
                &keys,
                KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL)
            ),
            Some(Action::Quit)
        );
        // h / l bound to other actions are no longer photo steps
        assert_eq!(viewer_key_to_action(&keys, ev('h')), Some(Action::Help));
        assert_eq!(viewer_key_to_action(&keys, ev('l')), Some(Action::End));
        // with back only on ←, the quit key is shown as the way out
        let only_left = KeyMap::from_config(
            &[("back".to_string(), KeyList::One("Left".into()))]
                .into_iter()
                .collect(),
        )
        .unwrap();
        assert_eq!(viewer_close_key(&only_left), "q");
    }

    #[test]
    fn keys_follow_the_configured_map() {
        use crate::config::KeyList;
        let keys = KeyMap::from_config(
            &[("play".to_string(), KeyList::One("Enter".into()))]
                .into_iter()
                .chain([("activate".to_string(), KeyList::One("Space".into()))])
                .collect(),
        )
        .unwrap();
        assert_eq!(
            key_to_action(&keys, key(KeyCode::Enter)),
            Some(Action::Play)
        );
        assert_eq!(key_to_action(&keys, key(KeyCode::Char('p'))), None);
        assert_eq!(
            key_to_action(
                &keys,
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)
            ),
            Some(Action::Quit)
        );
    }

    #[test]
    fn search_keys_and_button() {
        assert_eq!(
            key_to_action(&KeyMap::default(), key(KeyCode::Char('/'))),
            Some(Action::Search)
        );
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
