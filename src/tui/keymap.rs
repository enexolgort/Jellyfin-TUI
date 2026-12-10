//! Configurable keybindings: the `[keys]` table of the config file, on top of the
//! defaults.
//!
//! Each bindable [`Command`] has a snake_case name (`play`, `next`, …) and one or
//! more keys; the first is its *primary* key, the one buttons and the help show.
//! Listing an action in `[keys]` replaces all of its default keys. A key bound to
//! two actions, an unknown action name or an unreadable key is a config error.
//! `Ctrl+C` always quits and cannot be bound to anything else.
//!
//! Full list of actions and defaults: `docs/KEYBINDINGS.md`.

use super::action::{Action, SEEK_STEP};
use crate::config::KeyBindings;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::collections::HashMap;
use std::fmt;

/// A bindable action, as named in the `[keys]` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Command {
    Up,
    Down,
    PageUp,
    PageDown,
    First,
    Last,
    Open,
    Activate,
    Back,
    FocusNext,
    FocusPrev,
    Play,
    PlayFromStart,
    Tracks,
    MarkPlayed,
    Favorite,
    Pause,
    SeekBack,
    SeekForward,
    Next,
    Previous,
    Stop,
    Shuffle,
    Repeat,
    Search,
    Sort,
    Filter,
    GoToArtist,
    GoToAlbum,
    Genres,
    GoToGenre,
    Refresh,
    Help,
    Quit,
}

/// Name, default keys (primary first, in config syntax) and the action, per command.
const COMMANDS: &[(Command, &str, &[&str])] = &[
    (Command::Up, "up", &["Up", "k"]),
    (Command::Down, "down", &["Down", "j"]),
    (Command::PageUp, "page_up", &["PageUp"]),
    (Command::PageDown, "page_down", &["PageDown"]),
    (Command::First, "first", &["g", "Home"]),
    (Command::Last, "last", &["G", "End"]),
    (Command::Open, "open", &["Right", "l"]),
    (Command::Activate, "activate", &["Enter", "Space"]),
    (Command::Back, "back", &["Esc", "Backspace", "Left", "h"]),
    (Command::FocusNext, "focus_next", &["Tab"]),
    (Command::FocusPrev, "focus_prev", &["BackTab"]),
    (Command::Play, "play", &["p"]),
    (Command::PlayFromStart, "play_from_start", &["P"]),
    (Command::Tracks, "tracks", &["t"]),
    (Command::MarkPlayed, "mark_played", &["w"]),
    (Command::Favorite, "favorite", &["f"]),
    (Command::Pause, "pause", &["x"]),
    (Command::SeekBack, "seek_back", &["["]),
    (Command::SeekForward, "seek_forward", &["]"]),
    (Command::Next, "next", &["n"]),
    (Command::Previous, "previous", &["b"]),
    (Command::Stop, "stop", &["s"]),
    (Command::Shuffle, "shuffle", &["S"]),
    (Command::Repeat, "repeat", &["R"]),
    (Command::Search, "search", &["/"]),
    (Command::Sort, "sort", &["o"]),
    (Command::Filter, "filter", &["F"]),
    (Command::GoToArtist, "go_to_artist", &["a"]),
    (Command::GoToAlbum, "go_to_album", &["A"]),
    (Command::Genres, "genres", &["e"]),
    (Command::GoToGenre, "go_to_genre", &["E"]),
    (Command::Refresh, "refresh", &["r", "F5"]),
    (Command::Help, "help", &["?", "F1"]),
    (Command::Quit, "quit", &["q"]),
];

impl Command {
    /// Every command, in the order of the docs and of conflict reports.
    pub fn all() -> impl Iterator<Item = Command> {
        COMMANDS.iter().map(|(c, _, _)| *c)
    }

    fn entry(self) -> &'static (Command, &'static str, &'static [&'static str]) {
        COMMANDS
            .iter()
            .find(|(c, _, _)| *c == self)
            .expect("every command is in COMMANDS")
    }

    /// The name used in the `[keys]` table, e.g. `play_from_start`.
    pub fn name(self) -> &'static str {
        self.entry().1
    }

    /// Default keys, in config syntax, primary first.
    pub fn default_keys(self) -> &'static [&'static str] {
        self.entry().2
    }

    pub fn from_name(name: &str) -> Option<Command> {
        COMMANDS
            .iter()
            .find(|(_, n, _)| *n == name)
            .map(|(c, _, _)| *c)
    }

    /// The action a key bound to this command performs.
    pub fn action(self) -> Action {
        match self {
            Command::Up => Action::Up,
            Command::Down => Action::Down,
            Command::PageUp => Action::PageUp,
            Command::PageDown => Action::PageDown,
            Command::First => Action::Home,
            Command::Last => Action::End,
            Command::Open => Action::Open,
            Command::Activate => Action::Activate,
            Command::Back => Action::Back,
            Command::FocusNext => Action::FocusNext,
            Command::FocusPrev => Action::FocusPrev,
            Command::Play => Action::Play,
            Command::PlayFromStart => Action::PlayFromStart,
            Command::Tracks => Action::ChooseTracks,
            Command::MarkPlayed => Action::TogglePlayed,
            Command::Favorite => Action::ToggleFavorite,
            Command::Pause => Action::TogglePause,
            Command::SeekBack => Action::SeekBy(-SEEK_STEP),
            Command::SeekForward => Action::SeekBy(SEEK_STEP),
            Command::Next => Action::Next,
            Command::Previous => Action::Previous,
            Command::Stop => Action::Stop,
            Command::Shuffle => Action::ToggleShuffle,
            Command::Repeat => Action::CycleRepeat,
            Command::Search => Action::Search,
            Command::Sort => Action::SortMenu,
            Command::Filter => Action::FilterMenu,
            Command::GoToArtist => Action::GoToArtist(None),
            Command::GoToAlbum => Action::GoToAlbum(None),
            Command::Genres => Action::BrowseGenres,
            Command::GoToGenre => Action::GoToGenre(None, None),
            Command::Refresh => Action::Refresh,
            Command::Help => Action::Help,
            Command::Quit => Action::Quit,
        }
    }
}

/// A key with its modifiers, normalised so that what the terminal sends and what
/// the config says compare equal: characters carry their case instead of Shift
/// (`G`, `?`), Ctrl/Alt letters are lower case (terminals rarely tell Ctrl+Shift+Q
/// from Ctrl+Q), Shift+Tab is `BackTab`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key {
    pub code: KeyCode,
    pub modifiers: KeyModifiers,
}

const MODIFIERS: KeyModifiers = KeyModifiers::CONTROL
    .union(KeyModifiers::ALT)
    .union(KeyModifiers::SHIFT);

impl Key {
    fn new(code: KeyCode, modifiers: KeyModifiers) -> Key {
        let mut modifiers = modifiers & MODIFIERS;
        let code = match code {
            KeyCode::Char(c) => {
                modifiers.remove(KeyModifiers::SHIFT);
                if modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
                    KeyCode::Char(c.to_ascii_lowercase())
                } else {
                    KeyCode::Char(c)
                }
            }
            KeyCode::BackTab => {
                modifiers.remove(KeyModifiers::SHIFT);
                KeyCode::BackTab
            }
            other => other,
        };
        Key { code, modifiers }
    }

    pub fn from_event(event: KeyEvent) -> Key {
        Key::new(event.code, event.modifiers)
    }

    /// A key event that maps to this key (for tests and the photo viewer's labels).
    pub fn event(self) -> KeyEvent {
        KeyEvent::new(self.code, self.modifiers)
    }

    /// Parse config syntax: a single character (case-sensitive), or a key name
    /// (case-insensitive), with optional `ctrl+`, `alt+`, `shift+` prefixes.
    pub fn parse(text: &str) -> Result<Key, String> {
        let mut rest = text;
        let mut modifiers = KeyModifiers::NONE;
        while let Some((prefix, after)) = rest.split_once('+') {
            let modifier = match prefix.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => KeyModifiers::CONTROL,
                "alt" => KeyModifiers::ALT,
                "shift" => KeyModifiers::SHIFT,
                // `+` itself (or the `+` of `ctrl++`); `a+b` fails below as a key name
                _ if after.is_empty() || prefix.chars().count() <= 1 => break,
                _ => {
                    return Err(format!(
                        "unknown modifier \"{prefix}\" (use ctrl, alt, shift)"
                    ));
                }
            };
            if after.is_empty() {
                return Err("empty key".into());
            }
            modifiers |= modifier;
            rest = after;
        }
        if rest.is_empty() {
            return Err("empty key".into());
        }
        let mut chars = rest.chars();
        let code = match (chars.next(), chars.next()) {
            (Some(c), None) => {
                if c.is_whitespace() || c.is_control() {
                    return Err("write a space as \"Space\"".into());
                }
                if modifiers.contains(KeyModifiers::SHIFT) {
                    if !c.is_alphabetic() {
                        return Err(format!(
                            "shift+{c}: write the shifted character itself (e.g. \"?\")"
                        ));
                    }
                    modifiers.remove(KeyModifiers::SHIFT);
                    KeyCode::Char(c.to_uppercase().next().unwrap_or(c))
                } else {
                    KeyCode::Char(c)
                }
            }
            _ => named_key(rest).ok_or_else(|| format!("unknown key name \"{rest}\""))?,
        };
        let code = match code {
            KeyCode::Tab if modifiers.contains(KeyModifiers::SHIFT) => KeyCode::BackTab,
            other => other,
        };
        Ok(Key::new(code, modifiers))
    }

    /// The key in config syntax (`ctrl+q`, `PageUp`, `G`), for error messages.
    pub fn config_name(self) -> String {
        let mut out = String::new();
        for (flag, name) in [
            (KeyModifiers::CONTROL, "ctrl+"),
            (KeyModifiers::ALT, "alt+"),
            (KeyModifiers::SHIFT, "shift+"),
        ] {
            if self.modifiers.contains(flag) {
                out.push_str(name);
            }
        }
        match self.code {
            KeyCode::Char(' ') => out.push_str("Space"),
            KeyCode::Char(c) => out.push(c),
            code => out.push_str(&code_name(code, false)),
        }
        out
    }
}

fn named_key(name: &str) -> Option<KeyCode> {
    let lower = name.to_ascii_lowercase();
    Some(match lower.as_str() {
        "enter" | "return" => KeyCode::Enter,
        "esc" | "escape" => KeyCode::Esc,
        "tab" => KeyCode::Tab,
        "backtab" => KeyCode::BackTab,
        "space" => KeyCode::Char(' '),
        "backspace" => KeyCode::Backspace,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pageup" | "pgup" => KeyCode::PageUp,
        "pagedown" | "pgdn" => KeyCode::PageDown,
        "delete" | "del" => KeyCode::Delete,
        "insert" | "ins" => KeyCode::Insert,
        f if f.starts_with('f') => match f[1..].parse::<u8>() {
            Ok(n @ 1..=12) => KeyCode::F(n),
            _ => return None,
        },
        _ => return None,
    })
}

/// A key without modifiers; `display` uses the arrows and short names of the UI.
fn code_name(code: KeyCode, display: bool) -> String {
    match code {
        KeyCode::Char(' ') => "Space".into(),
        KeyCode::Char(c) => c.to_string(),
        KeyCode::Up if display => "↑".into(),
        KeyCode::Down if display => "↓".into(),
        KeyCode::Left if display => "←".into(),
        KeyCode::Right if display => "→".into(),
        KeyCode::PageUp if display => "PgUp".into(),
        KeyCode::PageDown if display => "PgDn".into(),
        KeyCode::BackTab if display => "Shift+Tab".into(),
        KeyCode::Delete if display => "Del".into(),
        KeyCode::Insert if display => "Ins".into(),
        KeyCode::F(n) => format!("F{n}"),
        other => format!("{other:?}"), // Up, PageUp, BackTab, Enter, Esc, …
    }
}

/// How the UI shows a key: `p`, `Enter`, `Ctrl+Q`, `→`, `PgUp`.
impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (flag, name) in [
            (KeyModifiers::CONTROL, "Ctrl+"),
            (KeyModifiers::ALT, "Alt+"),
            (KeyModifiers::SHIFT, "Shift+"),
        ] {
            if self.modifiers.contains(flag) {
                f.write_str(name)?;
            }
        }
        match self.code {
            // Ctrl+Q reads better than Ctrl+q
            KeyCode::Char(c) if c != ' ' && !self.modifiers.is_empty() => {
                write!(f, "{}", c.to_ascii_uppercase())
            }
            code => f.write_str(&code_name(code, true)),
        }
    }
}

/// Problems in the `[keys]` table, one line each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyMapError(pub Vec<String>);

impl fmt::Display for KeyMapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, problem) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str("\n")?;
            }
            write!(f, "  - {problem}")?;
        }
        Ok(())
    }
}

impl std::error::Error for KeyMapError {}

/// Which key does what: the defaults with the config's `[keys]` applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyMap {
    by_key: HashMap<Key, Command>,
    by_command: HashMap<Command, Vec<Key>>,
}

/// Always quits, whatever the config says.
fn is_ctrl_c(key: Key) -> bool {
    key == Key::new(KeyCode::Char('c'), KeyModifiers::CONTROL)
}

impl Default for KeyMap {
    fn default() -> Self {
        KeyMap::from_config(&KeyBindings::new()).expect("the default keys are valid")
    }
}

impl KeyMap {
    /// The defaults, with each action listed in `config` getting exactly the keys given.
    pub fn from_config(config: &KeyBindings) -> Result<KeyMap, KeyMapError> {
        let mut problems = Vec::new();
        let mut overrides: HashMap<Command, Vec<Key>> = HashMap::new();
        for (name, list) in config {
            let Some(command) = Command::from_name(name) else {
                let names: Vec<_> = Command::all().map(Command::name).collect();
                problems.push(format!(
                    "unknown action \"{name}\" (actions: {})",
                    names.join(", ")
                ));
                continue;
            };
            let texts = list.keys();
            if texts.is_empty() {
                problems.push(format!("{name}: needs at least one key"));
                continue;
            }
            let mut keys = Vec::new();
            for text in texts {
                match Key::parse(text) {
                    Ok(key) if is_ctrl_c(key) && command != Command::Quit => problems.push(
                        format!("{name}: ctrl+c always quits and cannot be bound to {name}"),
                    ),
                    Ok(key) => keys.push(key),
                    Err(e) => problems.push(format!("{name}: cannot read key \"{text}\": {e}")),
                }
            }
            overrides.insert(command, keys);
        }

        let mut map = KeyMap {
            by_key: HashMap::new(),
            by_command: HashMap::new(),
        };
        for command in Command::all() {
            let keys = overrides.remove(&command).unwrap_or_else(|| {
                command
                    .default_keys()
                    .iter()
                    .map(|k| Key::parse(k).expect("default keys parse"))
                    .collect()
            });
            let mut unique: Vec<Key> = Vec::new();
            for key in keys {
                if unique.contains(&key) || is_ctrl_c(key) {
                    continue; // Ctrl+C is handled before the map
                }
                match map.by_key.get(&key) {
                    Some(other) => problems.push(format!(
                        "key \"{}\" is bound to both {} and {}; give one of them other keys",
                        key.config_name(),
                        other.name(),
                        command.name()
                    )),
                    None => {
                        map.by_key.insert(key, command);
                    }
                }
                unique.push(key);
            }
            map.by_command.insert(command, unique);
        }
        if problems.is_empty() {
            Ok(map)
        } else {
            Err(KeyMapError(problems))
        }
    }

    /// The action of a key press. Ctrl+C always quits. Named keys (arrows, Enter…)
    /// with modifiers that are not bound fall back to the plain key.
    pub fn action(&self, event: KeyEvent) -> Option<Action> {
        self.command(event).map(Command::action)
    }

    pub fn command(&self, event: KeyEvent) -> Option<Command> {
        let key = Key::from_event(event);
        if is_ctrl_c(key) {
            return Some(Command::Quit);
        }
        if let Some(command) = self.by_key.get(&key) {
            return Some(*command);
        }
        match key.code {
            KeyCode::Char(_) => None,
            code => self
                .by_key
                .get(&Key::new(code, KeyModifiers::NONE))
                .copied(),
        }
    }

    /// The keys of a command, primary first.
    pub fn keys(&self, command: Command) -> &[Key] {
        self.by_command.get(&command).map_or(&[], Vec::as_slice)
    }

    /// The primary key of a command as shown on buttons (`p`, `Ctrl+Q`).
    pub fn label(&self, command: Command) -> String {
        self.keys(command)
            .first()
            .map_or_else(String::new, ToString::to_string)
    }

    /// All keys of a command for the help overlay: `↑ / k`.
    pub fn labels(&self, command: Command) -> String {
        self.keys(command)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(" / ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::KeyList;

    fn parse(s: &str) -> Key {
        Key::parse(s).unwrap_or_else(|e| panic!("{s}: {e}"))
    }

    fn key(code: KeyCode, modifiers: KeyModifiers) -> Key {
        Key { code, modifiers }
    }

    fn bindings(pairs: &[(&str, &[&str])]) -> KeyBindings {
        pairs
            .iter()
            .map(|(name, keys)| {
                let list = match keys {
                    [one] => KeyList::One(one.to_string()),
                    many => KeyList::Many(many.iter().map(|k| k.to_string()).collect()),
                };
                (name.to_string(), list)
            })
            .collect()
    }

    fn ev(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn parses_characters_names_and_modifiers() {
        let none = KeyModifiers::NONE;
        let ctrl = KeyModifiers::CONTROL;
        let cases = [
            ("p", key(KeyCode::Char('p'), none)),
            ("P", key(KeyCode::Char('P'), none)),
            ("shift+p", key(KeyCode::Char('P'), none)),
            ("?", key(KeyCode::Char('?'), none)),
            ("+", key(KeyCode::Char('+'), none)),
            ("[", key(KeyCode::Char('['), none)),
            ("ctrl+q", key(KeyCode::Char('q'), ctrl)),
            ("Ctrl+Q", key(KeyCode::Char('q'), ctrl)),
            ("CTRL++", key(KeyCode::Char('+'), ctrl)),
            ("alt+x", key(KeyCode::Char('x'), KeyModifiers::ALT)),
            (
                "ctrl+alt+Delete",
                key(KeyCode::Delete, ctrl | KeyModifiers::ALT),
            ),
            ("Enter", key(KeyCode::Enter, none)),
            ("enter", key(KeyCode::Enter, none)),
            ("ESC", key(KeyCode::Esc, none)),
            ("Space", key(KeyCode::Char(' '), none)),
            ("Tab", key(KeyCode::Tab, none)),
            ("shift+tab", key(KeyCode::BackTab, none)),
            ("BackTab", key(KeyCode::BackTab, none)),
            ("Backspace", key(KeyCode::Backspace, none)),
            ("PageUp", key(KeyCode::PageUp, none)),
            ("pagedown", key(KeyCode::PageDown, none)),
            ("Home", key(KeyCode::Home, none)),
            ("End", key(KeyCode::End, none)),
            ("Left", key(KeyCode::Left, none)),
            ("shift+Right", key(KeyCode::Right, KeyModifiers::SHIFT)),
            ("F1", key(KeyCode::F(1), none)),
            ("f12", key(KeyCode::F(12), none)),
        ];
        for (text, expected) in cases {
            assert_eq!(parse(text), expected, "{text}");
        }
    }

    #[test]
    fn rejects_unreadable_keys() {
        for bad in [
            "", " ", "ctrl+", "hyper+x", "F13", "F0", "Foo", "shift+1", "ab", "ctrl+Foo",
        ] {
            assert!(Key::parse(bad).is_err(), "{bad:?} should not parse");
        }
    }

    #[test]
    fn displays_keys_readably() {
        let cases = [
            ("p", "p"),
            ("P", "P"),
            ("ctrl+q", "Ctrl+Q"),
            ("alt+Enter", "Alt+Enter"),
            ("Enter", "Enter"),
            ("Esc", "Esc"),
            ("Space", "Space"),
            ("Right", "→"),
            ("PageDown", "PgDn"),
            ("shift+tab", "Shift+Tab"),
            ("F5", "F5"),
        ];
        for (text, shown) in cases {
            assert_eq!(parse(text).to_string(), shown, "{text}");
        }
        assert_eq!(parse("ctrl+q").config_name(), "ctrl+q");
        assert_eq!(parse("PageUp").config_name(), "PageUp");
        assert_eq!(parse("Space").config_name(), "Space");
    }

    #[test]
    fn terminal_events_match_config_keys() {
        // what terminals send for shifted characters, Shift+Tab, Ctrl+letters
        let map = KeyMap::default();
        let cases = [
            (
                KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT),
                Action::End,
            ),
            (
                KeyEvent::new(KeyCode::Char('?'), KeyModifiers::SHIFT),
                Action::Help,
            ),
            (
                KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
                Action::FocusPrev,
            ),
            // modifiers on named keys fall back to the plain key, as before
            (
                KeyEvent::new(KeyCode::Down, KeyModifiers::SHIFT),
                Action::Down,
            ),
            (
                KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL),
                Action::Activate,
            ),
        ];
        for (event, action) in cases {
            assert_eq!(map.action(event), Some(action), "{event:?}");
        }
        // but not on characters
        assert_eq!(
            map.action(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL)),
            None
        );
        assert_eq!(
            map.action(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::ALT)),
            None
        );
    }

    /// Every binding of v0.7.0's hard-coded `key_to_action`, unchanged.
    #[test]
    fn defaults_are_the_previous_bindings() {
        let map = KeyMap::default();
        let chars = [
            ('k', Action::Up),
            ('j', Action::Down),
            ('g', Action::Home),
            ('G', Action::End),
            ('l', Action::Open),
            ('h', Action::Back),
            (' ', Action::Activate),
            ('p', Action::Play),
            ('P', Action::PlayFromStart),
            ('S', Action::ToggleShuffle),
            ('R', Action::CycleRepeat),
            ('t', Action::ChooseTracks),
            ('w', Action::TogglePlayed),
            ('f', Action::ToggleFavorite),
            ('x', Action::TogglePause),
            ('[', Action::SeekBy(-SEEK_STEP)),
            (']', Action::SeekBy(SEEK_STEP)),
            ('n', Action::Next),
            ('b', Action::Previous),
            ('s', Action::Stop),
            ('/', Action::Search),
            ('o', Action::SortMenu),
            ('F', Action::FilterMenu),
            ('a', Action::GoToArtist(None)),
            ('A', Action::GoToAlbum(None)),
            ('e', Action::BrowseGenres),
            ('E', Action::GoToGenre(None, None)),
            ('r', Action::Refresh),
            ('?', Action::Help),
            ('q', Action::Quit),
        ];
        for (c, action) in chars {
            assert_eq!(map.action(ev(KeyCode::Char(c))), Some(action), "{c}");
        }
        let named = [
            (KeyCode::Up, Action::Up),
            (KeyCode::Down, Action::Down),
            (KeyCode::PageUp, Action::PageUp),
            (KeyCode::PageDown, Action::PageDown),
            (KeyCode::Home, Action::Home),
            (KeyCode::End, Action::End),
            (KeyCode::Enter, Action::Activate),
            (KeyCode::Right, Action::Open),
            (KeyCode::Left, Action::Back),
            (KeyCode::Backspace, Action::Back),
            (KeyCode::Esc, Action::Back),
            (KeyCode::Tab, Action::FocusNext),
            (KeyCode::BackTab, Action::FocusPrev),
            (KeyCode::F(1), Action::Help),
            (KeyCode::F(5), Action::Refresh),
        ];
        for (code, action) in named {
            assert_eq!(map.action(ev(code)), Some(action), "{code:?}");
        }
        // nothing else is bound
        let bound = chars.len() + named.len();
        assert_eq!(map.by_key.len(), bound);
        assert_eq!(map.action(ev(KeyCode::Char('z'))), None);
        assert_eq!(map.action(ev(KeyCode::F(2))), None);
        assert_eq!(map.action(ev(KeyCode::Delete)), None);
    }

    #[test]
    fn overrides_replace_the_defaults_of_that_action_only() {
        let map = KeyMap::from_config(&bindings(&[
            ("play", &["Enter"]),
            ("activate", &["Space"]),
            ("next", &["N", "ctrl+Right"]),
            ("quit", &["ctrl+q"]),
        ]))
        .unwrap();
        assert_eq!(map.action(ev(KeyCode::Enter)), Some(Action::Play));
        assert_eq!(map.action(ev(KeyCode::Char('p'))), None, "p was replaced");
        assert_eq!(map.action(ev(KeyCode::Char(' '))), Some(Action::Activate));
        assert_eq!(
            map.action(KeyEvent::new(KeyCode::Char('N'), KeyModifiers::SHIFT)),
            Some(Action::Next)
        );
        assert_eq!(
            map.action(KeyEvent::new(KeyCode::Right, KeyModifiers::CONTROL)),
            Some(Action::Next)
        );
        assert_eq!(map.action(ev(KeyCode::Right)), Some(Action::Open));
        assert_eq!(map.action(ev(KeyCode::Char('n'))), None);
        assert_eq!(map.action(ev(KeyCode::Char('q'))), None);
        assert_eq!(
            map.action(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL)),
            Some(Action::Quit)
        );
        // untouched actions keep their defaults
        assert_eq!(
            map.action(ev(KeyCode::Char('x'))),
            Some(Action::TogglePause)
        );
        // the primary key is the first one listed
        assert_eq!(map.label(Command::Next), "N");
        assert_eq!(map.labels(Command::Next), "N / Ctrl+→");
        assert_eq!(map.label(Command::Quit), "Ctrl+Q");
        assert_eq!(map.label(Command::Play), "Enter");
    }

    #[test]
    fn ctrl_c_always_quits() {
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        let remapped = KeyMap::from_config(&bindings(&[("quit", &["Q"])])).unwrap();
        for map in [KeyMap::default(), remapped] {
            assert_eq!(map.action(ctrl_c), Some(Action::Quit));
            assert_eq!(
                map.action(KeyEvent::new(
                    KeyCode::Char('C'),
                    KeyModifiers::CONTROL | KeyModifiers::SHIFT
                )),
                Some(Action::Quit)
            );
        }
        // listing it for quit is harmless; for anything else it is an error
        assert!(KeyMap::from_config(&bindings(&[("quit", &["q", "ctrl+c"])])).is_ok());
        let err = KeyMap::from_config(&bindings(&[("play", &["ctrl+c"])])).unwrap_err();
        assert_eq!(
            err.0,
            vec!["play: ctrl+c always quits and cannot be bound to play"]
        );
    }

    #[test]
    fn conflicts_are_reported_with_key_and_actions() {
        let err = KeyMap::from_config(&bindings(&[("play", &["n"])])).unwrap_err();
        assert_eq!(
            err.0,
            vec!["key \"n\" is bound to both play and next; give one of them other keys"]
        );
        // between two overrides, and several at once
        let err = KeyMap::from_config(&bindings(&[
            ("stop", &["ctrl+x"]),
            ("pause", &["ctrl+x"]),
            ("help", &["Right"]),
        ]))
        .unwrap_err();
        assert_eq!(err.0.len(), 2, "{err}");
        assert!(
            err.0[1].contains("\"Right\" is bound to both open and help"),
            "{err}"
        );
        assert!(
            err.0[0].contains("\"ctrl+x\" is bound to both pause and stop"),
            "{err}"
        );
        // a key repeated for the same action is fine
        assert!(KeyMap::from_config(&bindings(&[("play", &["p", "p"])])).is_ok());
        // moving a key away from its default action is fine
        assert!(KeyMap::from_config(&bindings(&[("play", &["n"]), ("next", &["N"])])).is_ok());
    }

    #[test]
    fn unknown_actions_bad_keys_and_empty_lists_are_errors() {
        let err = KeyMap::from_config(&bindings(&[
            ("jump", &["J"]),
            ("play", &["ctrl+"]),
            ("stop", &[]),
        ]))
        .unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("unknown action \"jump\" (actions: up, down,"),
            "{text}"
        );
        assert!(
            text.contains("play: cannot read key \"ctrl+\": empty key"),
            "{text}"
        );
        assert!(text.contains("stop: needs at least one key"), "{text}");
        assert_eq!(text.lines().count(), 3, "{text}");
    }

    #[test]
    fn every_command_has_a_unique_name_and_valid_defaults() {
        let names: std::collections::HashSet<_> = Command::all().map(Command::name).collect();
        assert_eq!(names.len(), COMMANDS.len());
        for command in Command::all() {
            assert_eq!(Command::from_name(command.name()), Some(command));
            assert!(!command.default_keys().is_empty(), "{command:?}");
            let name = command.name();
            assert!(
                name.chars().all(|c| c.is_ascii_lowercase() || c == '_'),
                "{name}"
            );
        }
    }

    #[test]
    fn the_docs_list_every_action_with_its_defaults() {
        let docs = include_str!("../../docs/KEYBINDINGS.md");
        for command in Command::all() {
            let row = format!("| `{}` |", command.name());
            let line = docs
                .lines()
                .find(|l| l.starts_with(&row))
                .unwrap_or_else(|| panic!("docs/KEYBINDINGS.md has no row {row}"));
            let defaults: Vec<_> = command
                .default_keys()
                .iter()
                .map(|k| format!("`{k}`"))
                .collect();
            assert!(
                line.contains(&defaults.join(", ")),
                "{row} should list {}: {line}",
                defaults.join(", ")
            );
        }
    }

    #[test]
    fn the_readme_example_is_valid() {
        let readme = include_str!("../../README.md");
        let start = readme
            .find("```toml\n[keys]")
            .expect("README has a [keys] example");
        let block = &readme[start + "```toml\n".len()..];
        let block = &block[..block.find("```").unwrap()];
        #[derive(serde::Deserialize)]
        struct File {
            keys: KeyBindings,
        }
        let file: File = toml::from_str(block).unwrap();
        assert!(!file.keys.is_empty());
        KeyMap::from_config(&file.keys).unwrap_or_else(|e| panic!("{e}"));
    }
}
