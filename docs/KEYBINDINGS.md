# Keybindings

Every key of the main screen can be changed in the `[keys]` table of
`~/.config/jellyfin-tui/config.toml`:

```toml
[keys]
play = "ctrl+p"            # one key: replaces the default(s) of that action
next = ["N", "ctrl+Right"] # several keys: the first is shown on buttons
quit = "ctrl+q"
```

- Actions you don't list keep their default keys. Listing an action replaces
  **all** of its defaults, so `play = "ctrl+p"` frees `p`.
- Buttons, the player bar, the list header, the search button, the status bar and
  the help overlay (`?`) show the first key of each action.
- Errors stop the program at startup with a message saying what is wrong
  (nothing runs with keys you didn't expect):
  - a key bound to two actions (after your changes are applied), e.g.
    `play = "n"` while `next` still has its default `n`: give one of them other
    keys, e.g. also set `next = "N"`;
  - an unknown action name;
  - a key that can't be read;
  - an empty list (`play = []`): every action keeps at least one key, so every
    button can be reached from the keyboard.
- **Ctrl+C always quits** and cannot be bound to another action, so a broken
  setup can always be left.

## Key syntax

| Write | Means |
|-------|-------|
| `p`, `/`, `?`, `[` | that character; letters are case-sensitive: `P` is Shift+p |
| `shift+p` | the same as `P` (only for letters; for other characters write the shifted one, e.g. `?`) |
| `Enter`, `Esc`, `Tab`, `BackTab` (Shift+Tab), `Space`, `Backspace`, `Delete`, `Insert` | named keys (any case) |
| `Up`, `Down`, `Left`, `Right`, `Home`, `End`, `PageUp`, `PageDown` | navigation keys |
| `F1` … `F12` | function keys |
| `ctrl+x`, `alt+x`, `shift+Up`, `ctrl+alt+Delete` | modifiers, joined with `+` (any case) |

Terminals can't tell Ctrl+Shift+Q from Ctrl+Q, so with Ctrl or Alt a letter's
case doesn't matter (`ctrl+Q` = `ctrl+q`; shown as `Ctrl+Q`). A named key with
modifiers that are not bound acts like the plain key (Shift+Down moves down),
as before.

## Actions and default keys

| Action | Default keys | What it does |
|--------|--------------|--------------|
| `up` | `Up`, `k` | move up |
| `down` | `Down`, `j` | move down |
| `page_up` | `PageUp` | page up |
| `page_down` | `PageDown` | page down |
| `first` | `g`, `Home` | first item |
| `last` | `G`, `End` | last item |
| `open` | `Right`, `l` | open the selected item |
| `activate` | `Enter`, `Space` | open the selected item, or press the focused button |
| `back` | `Esc`, `Backspace`, `Left`, `h` | go back; close help, the photo viewer |
| `focus_next` | `Tab` | focus the next element (list, buttons, player bar) |
| `focus_prev` | `BackTab` | focus the previous element |
| `play` | `p` | play (resumes where you left off) |
| `play_from_start` | `P` | play from the start |
| `tracks` | `t` | choose audio / subtitles, then play |
| `mark_played` | `w` | mark played / unplayed |
| `favorite` | `f` | favorite / unfavorite |
| `pause` | `x` | pause / resume playback |
| `seek_back` | `[` | seek back 10 s |
| `seek_forward` | `]` | seek forward 10 s |
| `next` | `n` | next in queue (or next episode); next photo |
| `previous` | `b` | previous (restarts if past 5 s); previous photo |
| `stop` | `s` | stop playback, clear the queue |
| `shuffle` | `S` | shuffle on / off |
| `repeat` | `R` | repeat: off → all → one |
| `search` | `/` | open the search box |
| `sort` | `o` | sort menu of the list |
| `filter` | `F` | filter menu of the list |
| `go_to_artist` | `a` | open the artist of the selected item (of the playing track when the player bar has focus) |
| `go_to_album` | `A` | open the album, with the track selected |
| `genres` | `e` | list the genres of the library shown (or selected on the home screen) |
| `go_to_genre` | `E` | open a genre of the selected item (of the playing track when the player bar has focus); a menu when it has several |
| `refresh` | `r`, `F5` | reload the list |
| `help` | `?`, `F1` | toggle the help overlay |
| `quit` | `q` | quit (Ctrl+C always quits too) |

## What stays fixed

- **Search box**: while it is open, keys type text; `Enter` searches, `Esc` (or
  Ctrl+C) cancels, `Backspace` deletes, Ctrl+W / Ctrl+H / Alt+Backspace delete a word.
- **Photo viewer**: `←` / `→` always step through photos, and so do `h` / `l`
  unless you bound them to an action other than `back` / `open`. Everything else
  follows your keys: the `back` and `quit` keys close the viewer (its Close button
  shows the first `back` key that isn't `←` / `h`), `help` opens the help, and
  `next` / `previous` / `up` / `down` step through photos.
- **Menus and the track picker** (sort, filter, audio / subtitles) use their own
  navigation keys (arrows, `j` / `k`, `Enter`, `Space`, `Esc`, `Tab`).
- **Mouse**: clicks, double-clicks and the wheel.
