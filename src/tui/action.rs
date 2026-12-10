//! The single action layer: keys and mouse clicks are both translated into an
//! [`Action`]; the app only ever handles actions.

use super::keymap::Command;

/// A button in the action bar under the details pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Play,
    /// Only shown when the item has a resume position.
    FromStart,
    Tracks,
    MarkPlayed,
    Favorite,
}

impl Button {
    /// Action-bar order, which is also the `Tab` focus order after the list.
    pub const ALL: [Button; 5] = [
        Button::Play,
        Button::FromStart,
        Button::Tracks,
        Button::MarkPlayed,
        Button::Favorite,
    ];

    /// The action a press of this button performs (same as its shortcut key).
    pub fn action(self) -> Action {
        match self {
            Button::Play => Action::Play,
            Button::FromStart => Action::PlayFromStart,
            Button::Tracks => Action::ChooseTracks,
            Button::MarkPlayed => Action::TogglePlayed,
            Button::Favorite => Action::ToggleFavorite,
        }
    }

    /// The bindable command whose primary key the button shows.
    pub fn command(self) -> Command {
        match self {
            Button::Play => Command::Play,
            Button::FromStart => Command::PlayFromStart,
            Button::Tracks => Command::Tracks,
            Button::MarkPlayed => Command::MarkPlayed,
            Button::Favorite => Command::Favorite,
        }
    }
}

/// A button in the player bar (shown while something plays).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerButton {
    Previous,
    SeekBack,
    PlayPause,
    SeekForward,
    Stop,
    Next,
    Shuffle,
    Repeat,
}

/// Seconds moved by the seek buttons and `[` / `]`.
pub const SEEK_STEP: i32 = 10;

impl PlayerButton {
    /// Player-bar order, which is also its `Tab` focus order.
    pub const ALL: [PlayerButton; 8] = [
        PlayerButton::Previous,
        PlayerButton::SeekBack,
        PlayerButton::PlayPause,
        PlayerButton::SeekForward,
        PlayerButton::Stop,
        PlayerButton::Next,
        PlayerButton::Shuffle,
        PlayerButton::Repeat,
    ];

    /// The action a press of this button performs (same as its shortcut key).
    pub fn action(self) -> Action {
        match self {
            PlayerButton::Previous => Action::Previous,
            PlayerButton::SeekBack => Action::SeekBy(-SEEK_STEP),
            PlayerButton::PlayPause => Action::TogglePause,
            PlayerButton::SeekForward => Action::SeekBy(SEEK_STEP),
            PlayerButton::Stop => Action::Stop,
            PlayerButton::Next => Action::Next,
            PlayerButton::Shuffle => Action::ToggleShuffle,
            PlayerButton::Repeat => Action::CycleRepeat,
        }
    }

    /// The bindable command whose primary key the button shows.
    pub fn command(self) -> Command {
        match self {
            PlayerButton::Previous => Command::Previous,
            PlayerButton::SeekBack => Command::SeekBack,
            PlayerButton::PlayPause => Command::Pause,
            PlayerButton::SeekForward => Command::SeekForward,
            PlayerButton::Stop => Command::Stop,
            PlayerButton::Next => Command::Next,
            PlayerButton::Shuffle => Command::Shuffle,
            PlayerButton::Repeat => Command::Repeat,
        }
    }
}

/// A button of the full-screen photo viewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewerButton {
    Previous,
    Close,
    Next,
}

impl ViewerButton {
    pub const ALL: [ViewerButton; 3] = [
        ViewerButton::Previous,
        ViewerButton::Close,
        ViewerButton::Next,
    ];

    /// The action a press of this button performs (same as its shortcut key).
    pub fn action(self) -> Action {
        match self {
            ViewerButton::Previous => Action::Previous,
            ViewerButton::Close => Action::Back,
            ViewerButton::Next => Action::Next,
        }
    }
}

/// A scrollable region of the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    List,
    Details,
}

/// Which item a link (artist, album) refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkFrom {
    /// The item selected in the list (details pane).
    Selected,
    /// The item playing (player bar).
    Playing,
}

/// The element that has keyboard focus. Exactly one at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    List,
    Button(Button),
    Player(PlayerButton),
}

impl Focus {
    /// `Tab` order: the list pane, each visible action-bar button, then the player
    /// bar buttons when the player bar is shown.
    pub fn order(buttons: &[Button], player_shown: bool) -> Vec<Focus> {
        let mut order = vec![Focus::List];
        order.extend(buttons.iter().copied().map(Focus::Button));
        if player_shown {
            order.extend(PlayerButton::ALL.map(Focus::Player));
        }
        order
    }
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
    /// Play ignoring the resume position.
    PlayFromStart,
    /// Open the artist of an item; `None` (keyboard): the playing item when the
    /// player bar has focus, else the selected one, else whichever has an artist.
    GoToArtist(Option<LinkFrom>),
    /// Open the album of an item (and select the track); `None` as above.
    GoToAlbum(Option<LinkFrom>),
    /// List the genres of the library shown (or selected on the home screen).
    BrowseGenres,
    /// Open a genre of an item: which item as for `GoToArtist`; which genre by
    /// index, or `None` for the only one / a menu to choose.
    GoToGenre(Option<LinkFrom>, Option<usize>),
    /// Open the sort menu of the list.
    SortMenu,
    /// Open the filter menu of the list.
    FilterMenu,
    TogglePlayed,
    ToggleFavorite,
    /// Player: pause / resume.
    TogglePause,
    /// Player: seek by this many seconds (negative = back).
    SeekBy(i32),
    /// Player: seek to a point of the item, in thousandths (click on the progress bar).
    SeekToPermille(u16),
    /// Shuffle the queue / restore its order.
    ToggleShuffle,
    /// Repeat: off → all → one → off.
    CycleRepeat,
    /// Player: stop and clear the queue.
    Stop,
    /// Player: skip to the next item in the queue.
    Next,
    /// Player: restart the item, or go to the previous one if near its start.
    Previous,
    /// Focus and press a player-bar button (mouse click).
    PressPlayer(PlayerButton),
    /// Press a photo-viewer button (mouse click).
    PressViewer(ViewerButton),
    /// Open the search box.
    Search,
    /// Choose audio and subtitle tracks, then play.
    ChooseTracks,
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
