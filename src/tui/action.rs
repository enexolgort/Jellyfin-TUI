//! The single action layer: keys and mouse clicks are both translated into an
//! [`Action`]; the app only ever handles actions.

/// A button in the action bar under the details pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Play,
    MarkPlayed,
    Favorite,
}

impl Button {
    /// Action-bar order, which is also the `Tab` focus order after the list.
    pub const ALL: [Button; 3] = [Button::Play, Button::MarkPlayed, Button::Favorite];

    /// The action a press of this button performs (same as its shortcut key).
    pub fn action(self) -> Action {
        match self {
            Button::Play => Action::Play,
            Button::MarkPlayed => Action::TogglePlayed,
            Button::Favorite => Action::ToggleFavorite,
        }
    }
}

/// A scrollable region of the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    List,
    Details,
}

/// The element that has keyboard focus. Exactly one at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    List,
    Button(Button),
}

impl Focus {
    /// `Tab` order: the list pane, then each action-bar button.
    pub const ORDER: [Focus; 4] = [
        Focus::List,
        Focus::Button(Button::Play),
        Focus::Button(Button::MarkPlayed),
        Focus::Button(Button::Favorite),
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Open the selected list item (folder → enter it, playable → play it).
    Open,
    /// Close the help overlay, or go up one level.
    Back,
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    FocusNext,
    FocusPrev,
    /// Move focus to the list pane.
    FocusList,
    /// Activate the focused element (list → Open, button → press it).
    Activate,
    Play,
    TogglePlayed,
    ToggleFavorite,
    /// Reload the current list.
    Refresh,
    Help,
    Quit,
    /// Select a list row by index (mouse click).
    Select(usize),
    /// Select a list row and open it (mouse double-click).
    OpenRow(usize),
    /// Focus and press an action-bar button (mouse click).
    Press(Button),
    /// Scroll wheel over a pane.
    ScrollUp(Pane),
    ScrollDown(Pane),
}
