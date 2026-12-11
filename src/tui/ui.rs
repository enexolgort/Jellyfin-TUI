//! Rendering of the app state. The only side effect is recording clickable regions
//! (and the list scroll offset) back into the app.

use super::action::{Button, Focus, LinkFrom, PlayerButton, ViewerButton};
use super::app::{
    App, Level, Repeat, StatusKind, display_title, format_time, is_audio, is_container, is_photo,
    resume_seconds, sort_label,
};
use super::images::{ImageEntry, ImageKey, ImageSize};
use super::input::{Target, help_lines, viewer_close_key};
use super::keymap::{Command, KeyMap};
use crate::api::models::{BaseItem, TICKS_PER_SECOND};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};
use ratatui_image::StatefulImage;

pub(crate) const ACCENT: Color = Color::Yellow;

fn pane_block(title: String, focused: bool) -> Block<'static> {
    let (style, border, marker) = if focused {
        (
            Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
            BorderType::Thick,
            "▶ ",
        )
    } else {
        (Style::new().fg(Color::DarkGray), BorderType::Plain, "")
    };
    Block::bordered()
        .border_type(border)
        .border_style(style)
        .title(Span::styled(format!(" {marker}{title} "), style))
}

/// Rows needed to show `labels` (two columns apart) without cutting one off,
/// wrapping as [`render_actions`] and [`render_player`] do.
fn button_rows(labels: &[String], width: u16) -> u16 {
    let (mut rows, mut x) = (1u16, 0u16);
    for label in labels {
        let w = Span::raw(label.as_str()).width() as u16;
        if x > 0 && x + w > width {
            rows += 1;
            x = 0;
        }
        x = x.saturating_add(w + 2);
    }
    rows
}

/// Draw the whole screen and record clickable regions in `app.hits`.
pub fn render(frame: &mut Frame, app: &mut App) {
    app.hits.clear();
    // Button rows grow (from two) when long custom keys make the labels wrap more.
    let player_height = match &app.now_playing {
        Some(np) => {
            let labels =
                PlayerButton::ALL.map(|b| player_label(b, np.paused, app.repeat, &app.keys));
            4 + button_rows(&labels, frame.area().width.saturating_sub(2)).max(2)
        }
        None => 0,
    };
    let [header, body, player, status] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(player_height),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    let [list, right] =
        Layout::horizontal([Constraint::Percentage(40), Constraint::Percentage(60)]).areas(body);
    let item = app.selected_item();
    let labels: Vec<String> = app
        .visible_buttons()
        .into_iter()
        .map(|b| button_label(b, item, &app.keys))
        .collect();
    let actions_height = 2 + button_rows(&labels, right.width.saturating_sub(2)).max(2);
    let [details, actions] =
        Layout::vertical([Constraint::Min(3), Constraint::Length(actions_height)]).areas(right);

    render_header(frame, app, header);
    render_list(frame, app, list);
    render_details(frame, app, details);
    render_actions(frame, app, actions);
    if app.now_playing.is_some() {
        render_player(frame, app, player);
    }
    render_status(frame, app, status);
    if app.viewer {
        render_viewer(frame, app);
    }
    if let Some(dialog) = app.tracks.as_mut() {
        dialog.picker.render(frame, frame.area());
    }
    if let Some(dialog) = app.menu.as_mut() {
        dialog.menu.render(frame, frame.area());
    }
    if app.show_help {
        render_help(frame, app);
    }
}

/// The header's search button, e.g. `[/ Search] `.
fn search_button(keys: &KeyMap) -> String {
    format!("[{} Search] ", keys.label(Command::Search))
}

fn render_header(frame: &mut Frame, app: &mut App, area: Rect) {
    let search = search_button(&app.keys);
    let button_width = Span::raw(search.as_str()).width() as u16;
    let [area, button] =
        Layout::horizontal([Constraint::Min(0), Constraint::Length(button_width)]).areas(area);
    let style = if app.search.is_some() {
        Style::new()
            .fg(Color::Black)
            .bg(ACCENT)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::new().fg(ACCENT)
    };
    frame.render_widget(Paragraph::new(Span::styled(search, style)), button);
    app.hits.push(button, Target::SearchButton);
    let line = Line::from(vec![
        Span::styled(
            " jellyfin-tui ",
            Style::new()
                .fg(Color::Black)
                .bg(ACCENT)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(
            " {} @ {} ",
            app.user,
            app.server.trim_end_matches('/')
        )),
        Span::styled(
            format!(" {}", app.breadcrumb()),
            Style::new().fg(Color::Cyan),
        ),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

/// First visible row so that `selected` stays on screen, moving as little as possible.
pub fn scroll_offset(offset: usize, selected: usize, height: usize) -> usize {
    if height == 0 || selected < offset {
        selected
    } else if selected >= offset + height {
        selected + 1 - height
    } else {
        offset
    }
}

fn item_label(item: &BaseItem) -> String {
    let data = item.user_data.as_ref();
    let mark = if data.is_some_and(|d| d.played) {
        "✓ "
    } else {
        "  "
    };
    let number = match (item.item_type.as_deref(), item.index_number) {
        (Some("Episode" | "Audio"), Some(n)) => format!("{n}. "),
        _ => String::new(),
    };
    let unplayed = match data.and_then(|d| d.unplayed_item_count) {
        Some(n) if n > 0 && is_container(item) => format!(" ({n})"),
        _ => String::new(),
    };
    let folder = if is_container(item) { " ›" } else { "" };
    let fav = if data.is_some_and(|d| d.is_favorite) {
        " ★"
    } else {
        ""
    };
    format!("{mark}{number}{}{unplayed}{fav}{folder}", item.name)
}

fn render_list(frame: &mut Frame, app: &mut App, area: Rect) {
    let focused = app.focus == Focus::List && !app.show_help;
    let mut title = app.level().map_or("Home".into(), |l| l.title.clone());
    if let Some((count, ticks)) = app.list_summary() {
        title.push_str(&format!(" · {count}"));
        if ticks > 0 {
            title.push_str(&format!(" · {}", format_runtime(ticks)));
        }
    }
    // " ▶ title " after the corner
    let title_width = Span::raw(format!(" ▶ {title} ")).width() as u16 + 1;
    let block = pane_block(title, focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    app.hits.push(area, Target::List);
    if let Some(view) = app.list_view() {
        render_list_buttons(frame, app, area, title_width, &view);
    }
    app.list_height = (inner.height as usize).max(1);

    let Some(level) = app.stack.last_mut() else {
        return;
    };
    if level.items.is_empty() {
        let (text, style) = empty_message(level, &app.keys);
        frame.render_widget(
            Paragraph::new(text).style(style).wrap(Wrap { trim: true }),
            inner,
        );
        return;
    }
    let height = inner.height as usize;
    level.offset = scroll_offset(level.offset, level.selected, height);
    let visible = level
        .items
        .iter()
        .enumerate()
        .skip(level.offset)
        .take(height);
    for (row, (index, item)) in visible.enumerate() {
        let rect = Rect::new(inner.x, inner.y + row as u16, inner.width, 1);
        let selected = index == level.selected;
        let style = match (selected, focused) {
            (true, true) => Style::new()
                .fg(Color::Black)
                .bg(ACCENT)
                .add_modifier(Modifier::BOLD),
            (true, false) => Style::new().bg(Color::DarkGray),
            _ => Style::new(),
        };
        let prefix = if selected { "›" } else { " " };
        let line = Line::from(format!("{prefix}{}", item_label(item))).style(style);
        frame.render_widget(Paragraph::new(line).style(style), rect);
        app.hits.push(rect, Target::ListRow(index));
    }
}

/// `[⇅ Name ↑ (o)] [⚲ Filter (F)]` on the top border of the list, right-aligned;
/// shorter labels on narrow panes.
fn render_list_buttons(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    title_width: u16,
    view: &crate::api::items::ListView,
) {
    let (genres_key, sort_key, filter_key) = (
        app.keys.label(Command::Genres),
        app.keys.label(Command::Sort),
        app.keys.label(Command::Filter),
    );
    let genres_full = format!("[♫ Genres ({genres_key})]");
    let sort_full = format!("[⇅ {} ({sort_key})]", sort_label(view));
    let filter_full = match view.filter_summary() {
        Some(summary) => format!("[⚲ {summary} ({filter_key})]"),
        None => format!("[⚲ Filter ({filter_key})]"),
    };
    let genres_short = format!("[♫ {genres_key}]");
    let sort_short = format!("[⇅ {sort_key}]");
    let filter_short = format!("[⚲ {filter_key}]");
    let room = area.width.saturating_sub(title_width + 2);
    let width = |texts: &[&String]| {
        texts
            .iter()
            .map(|t| Span::raw(t.as_str()).width() as u16)
            .sum::<u16>()
            + texts.len().saturating_sub(1) as u16
    };
    // the widest set that fits; the genres button goes first when space is short
    let Some(texts) = [
        vec![&genres_full, &sort_full, &filter_full],
        vec![&genres_short, &sort_full, &filter_full],
        vec![&genres_short, &sort_short, &filter_full],
        vec![&genres_short, &sort_short, &filter_short],
        vec![&sort_short, &filter_short],
    ]
    .into_iter()
    .find(|texts| width(texts) <= room) else {
        return; // too narrow: the keys still work
    };
    let normal = Style::new().fg(ACCENT);
    let active = Style::new()
        .fg(Color::Black)
        .bg(ACCENT)
        .add_modifier(Modifier::BOLD);
    let filter_style = if view.is_filtered() { active } else { normal };
    let targets = [
        Target::GenresButton,
        Target::SortButton,
        Target::FilterButton,
    ];
    let targets = &targets[3 - texts.len()..];
    // right-aligned on the top border, a space between buttons
    let mut x = area.x + area.width - 1 - width(&texts);
    for (i, (text, target)) in texts.iter().zip(targets).enumerate() {
        if i > 0 {
            frame.render_widget(Paragraph::new(" "), Rect::new(x, area.y, 1, 1));
            x += 1;
        }
        let w = Span::raw(text.as_str()).width() as u16;
        let style = if *target == Target::FilterButton {
            filter_style
        } else {
            normal
        };
        let rect = Rect::new(x, area.y, w, 1);
        frame.render_widget(Paragraph::new(Span::styled(text.as_str(), style)), rect);
        app.hits.push(rect, *target);
        x += w;
    }
}

fn empty_message(level: &Level, keys: &KeyMap) -> (String, Style) {
    let filters = match &level.source {
        crate::tui::app::Source::Children { view, .. } => view.filter_summary(),
        _ => None,
    };
    if level.loading {
        ("Loading…".into(), Style::new().fg(Color::DarkGray))
    } else if let Some(e) = &level.error {
        (
            format!(
                "Could not load: {e}\n\nPress {} to retry.",
                keys.label(Command::Refresh)
            ),
            Style::new().fg(Color::Red),
        )
    } else if let Some(filters) = filters {
        (
            format!(
                "Nothing matches the filters ({filters}).\n\nPress {} to change them.",
                keys.label(Command::Filter)
            ),
            Style::new().fg(Color::DarkGray),
        )
    } else {
        ("(empty)".into(), Style::new().fg(Color::DarkGray))
    }
}

/// `1h 42m` / `24m`.
pub fn format_runtime(ticks: i64) -> String {
    let minutes = ticks / TICKS_PER_SECOND / 60;
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m}m"),
        (h, m) => format!("{h}h {m:02}m"),
    }
}

/// `1:02:03` / `4:05`.
fn format_position(ticks: i64) -> String {
    let secs = ticks / TICKS_PER_SECOND;
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// A clickable part of a details line: line index, start column, width, target.
type DetailsLink = (usize, u16, u16, Target);

/// Links look like links.
fn link(style: Style) -> Style {
    style.add_modifier(Modifier::UNDERLINED)
}

fn text_width(text: &str) -> u16 {
    Span::raw(text).width() as u16
}

fn details_lines(item: &BaseItem) -> (Vec<Line<'static>>, Vec<DetailsLink>) {
    let mut links = Vec::new();
    // a track's title opens its album
    let title_style = Style::new().add_modifier(Modifier::BOLD);
    let title_style = if is_audio(item) && item.album_link().is_some() {
        links.push((
            0,
            0,
            text_width(&item.name),
            Target::AlbumLink(LinkFrom::Selected),
        ));
        link(title_style)
    } else {
        title_style
    };
    let mut lines = vec![Line::styled(item.name.clone(), title_style)];
    if let Some(series) = &item.series_name {
        let mut sub = series.clone();
        if let (Some(s), Some(e)) = (item.parent_index_number, item.index_number) {
            sub.push_str(&format!(" · S{s:02}E{e:02}"));
        }
        lines.push(Line::styled(sub, Style::new().fg(Color::Cyan)));
    }
    // music: artist · album (track n), the artist and the album are links
    let artist = item.album_artist.clone().filter(|a| !a.is_empty());
    let album = item
        .album
        .clone()
        .filter(|a| !a.is_empty() && *a != item.name);
    if artist.is_some() || album.is_some() {
        let index = lines.len();
        let cyan = Style::new().fg(Color::Cyan);
        let mut spans = Vec::new();
        let mut x = 0;
        if let Some(artist) = artist {
            let width = text_width(&artist);
            let style = if item.artist_link().is_some() {
                links.push((index, x, width, Target::ArtistLink(LinkFrom::Selected)));
                link(cyan)
            } else {
                cyan
            };
            spans.push(Span::styled(artist, style));
            x += width;
        }
        if let Some(album) = album {
            if !spans.is_empty() {
                spans.push(Span::styled(" · ", cyan));
                x += 3;
            }
            let style = if item.album_link().is_some() {
                links.push((
                    index,
                    x,
                    text_width(&album),
                    Target::AlbumLink(LinkFrom::Selected),
                ));
                link(cyan)
            } else {
                cyan
            };
            spans.push(Span::styled(album, style));
        }
        if item.item_type.as_deref() == Some("Audio")
            && let Some(n) = item.index_number
        {
            spans.push(Span::styled(format!(" (track {n})"), cyan));
        }
        lines.push(Line::from(spans));
    }

    // genres, each a link to what else is in it
    let genre_links = item.genre_links();
    if !genre_links.is_empty() {
        let index = lines.len();
        let label = "Genres: ";
        let mut x = text_width(label);
        let mut spans = vec![Span::styled(label, Style::new().fg(Color::Gray))];
        for (i, genre) in genre_links.iter().enumerate() {
            if i > 0 {
                spans.push(Span::styled(", ", Style::new().fg(Color::Gray)));
                x += 2;
            }
            let width = text_width(&genre.name);
            links.push((index, x, width, Target::GenreLink(LinkFrom::Selected, i)));
            spans.push(Span::styled(genre.name.clone(), link(Style::new())));
            x += width;
        }
        lines.push(Line::from(spans));
    } else if !item.genres.is_empty() {
        lines.push(Line::styled(
            format!("Genres: {}", item.genres.join(", ")),
            Style::new().fg(Color::Gray),
        ));
    }

    let mut meta = Vec::new();
    if let Some(kind) = &item.item_type {
        meta.push(kind.clone());
    }
    if let Some(year) = item.production_year {
        meta.push(year.to_string());
    }
    if let Some(ticks) = item.run_time_ticks.filter(|t| *t > 0) {
        // an album's or a playlist's running time is the sum of its contents
        if matches!(item.item_type.as_deref(), Some("MusicAlbum" | "Playlist")) {
            meta.push(format!("{} total", format_runtime(ticks)));
        } else {
            meta.push(format_runtime(ticks));
        }
    }
    if let Some(rating) = item.community_rating {
        meta.push(format!("★ {rating:.1}"));
    }
    if let Some(rating) = &item.official_rating {
        meta.push(rating.clone());
    }
    if let Some(n) = item.child_count.filter(|_| is_container(item)) {
        meta.push(format!("{n} items"));
    }
    if !meta.is_empty() {
        lines.push(Line::styled(
            meta.join("  ·  "),
            Style::new().fg(Color::Gray),
        ));
    }

    let mut state = Vec::new();
    if let Some(data) = &item.user_data {
        if data.played {
            state.push(Span::styled("✓ Played", Style::new().fg(Color::Green)));
        } else if is_container(item) {
            if let Some(n) = data.unplayed_item_count.filter(|n| *n > 0) {
                state.push(Span::raw(format!("{n} unplayed")));
            }
        } else {
            state.push(Span::raw("Unplayed"));
        }
        if data.playback_position_ticks > 0 {
            state.push(Span::raw(format!(
                "  Resume at {}",
                format_position(data.playback_position_ticks)
            )));
        }
        if data.is_favorite {
            state.push(Span::styled("  ★ Favorite", Style::new().fg(ACCENT)));
        }
    }
    if !state.is_empty() {
        lines.push(Line::from(state));
    }
    if let Some(overview) = item.overview.as_deref().filter(|o| !o.trim().is_empty()) {
        lines.push(Line::raw(""));
        lines.extend(overview.lines().map(|l| Line::raw(l.to_string())));
    }
    (lines, links)
}

/// Rows the lines occupy when wrapped to `width` (approximation for scroll clamping).
fn wrapped_height(lines: &[Line], width: u16) -> usize {
    let width = width.max(1) as usize;
    lines.iter().map(|l| l.width().max(1).div_ceil(width)).sum()
}

fn render_details(frame: &mut Frame, app: &mut App, area: Rect) {
    let block = pane_block("Details".into(), false);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    app.hits.push(area, Target::Details);
    let Some(item) = app.selected_item() else {
        let text = if app.level().is_some_and(|l| l.loading) {
            "Loading…"
        } else {
            "Nothing selected"
        };
        frame.render_widget(
            Paragraph::new(text).style(Style::new().fg(Color::DarkGray)),
            inner,
        );
        return;
    };
    let item = item.clone();
    // Poster/cover beside the text, or a photo above it.
    let image_id = item.image_item_id().map(str::to_string);
    let inner = if let Some(image_id) = image_id.filter(|_| app.images.enabled() && !app.viewer) {
        let key = ImageKey {
            item_id: image_id,
            size: ImageSize::Poster,
        };
        if is_photo(&item) {
            let [image, text] =
                Layout::vertical([Constraint::Percentage(70), Constraint::Min(2)]).areas(inner);
            render_image(frame, app, &[key], image);
            text
        } else {
            let width = (inner.width / 3).clamp(8, 30);
            let [image, _, text] = Layout::horizontal([
                Constraint::Length(width),
                Constraint::Length(1),
                Constraint::Min(10),
            ])
            .areas(inner);
            render_image(frame, app, &[key], image);
            text
        }
    } else {
        inner
    };
    let (lines, links) = details_lines(&item);
    let max_scroll = wrapped_height(&lines, inner.width).saturating_sub(inner.height as usize);
    app.details_scroll = app.details_scroll.min(max_scroll as u16);
    // Links are clickable where their row is known exactly: every line above them
    // fits on one row (wrapping is only estimated). The a / A keys always work.
    let first_row = -(app.details_scroll as isize);
    for (row, (index, line)) in (first_row..).zip(lines.iter().enumerate()) {
        let rows = line.width().max(1).div_ceil(inner.width.max(1) as usize) as isize;
        if rows > 1 {
            break;
        }
        for &(_, x, width, target) in links.iter().filter(|l| l.0 == index) {
            if (0..inner.height as isize).contains(&row) && x + width <= inner.width {
                let rect = Rect::new(inner.x + x, inner.y + row as u16, width, 1);
                app.hits.push(rect, target);
            }
        }
    }
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((app.details_scroll, 0)),
        inner,
    );
}

/// The label of an action-bar button for the current item; always shows the
/// (configured) shortcut.
pub fn button_label(button: Button, item: Option<&BaseItem>, keys: &KeyMap) -> String {
    let data = item.and_then(|i| i.user_data.as_ref());
    let text = match button {
        Button::Play if item.and_then(resume_seconds).is_some() => "▶ Resume",
        Button::Play => "▶ Play",
        Button::FromStart => "⟲ From start",
        Button::Tracks => "⚙ Tracks",
        Button::MarkPlayed if data.is_some_and(|d| d.played) => "✓ Mark unplayed",
        Button::MarkPlayed => "✓ Mark played",
        Button::Favorite if data.is_some_and(|d| d.is_favorite) => "★ Unfavorite",
        Button::Favorite => "★ Favorite",
    };
    format!("[{text} ({})]", keys.label(button.command()))
}

fn render_actions(frame: &mut Frame, app: &mut App, area: Rect) {
    let focused = matches!(app.focus, Focus::Button(_)) && !app.show_help;
    let block = pane_block("Actions".into(), focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let item = app.selected_item().cloned();
    let (mut x, mut y) = (inner.x, inner.y);
    let right = inner.x + inner.width;
    for button in app.visible_buttons() {
        let label = button_label(button, item.as_ref(), &app.keys);
        let full = Span::raw(label.as_str()).width() as u16;
        // wrap to the next line rather than cut a button off
        if x > inner.x && x + full > right && y + 1 < inner.y + inner.height {
            x = inner.x;
            y += 1;
        }
        let width = full.min(right.saturating_sub(x));
        if width == 0 {
            break;
        }
        let style = if app.is_focused(button) && !app.show_help {
            Style::new()
                .fg(Color::Black)
                .bg(ACCENT)
                .add_modifier(Modifier::BOLD)
        } else if item.is_none() {
            Style::new().fg(Color::DarkGray)
        } else {
            Style::new().fg(Color::White)
        };
        let rect = Rect::new(x, y, width, 1);
        frame.render_widget(Paragraph::new(Span::styled(label, style)), rect);
        app.hits.push(rect, Target::Button(button));
        x = x.saturating_add(width + 2);
    }
}

/// Draw the first of `keys` that is ready; otherwise say what is happening.
fn render_image(frame: &mut Frame, app: &mut App, keys: &[ImageKey], area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    if let Some(key) = keys
        .iter()
        .find(|k| matches!(app.images.get(k), Some(ImageEntry::Ready(_))))
        && let Some(ImageEntry::Ready(protocol)) = app.images.get_mut(key)
    {
        frame.render_stateful_widget(StatefulImage::default(), area, protocol.as_mut());
        return;
    }
    let text = match keys.first().and_then(|k| app.images.get(k)) {
        Some(ImageEntry::Failed) => "No image",
        _ => "Loading image…",
    };
    frame.render_widget(
        Paragraph::new(text).style(Style::new().fg(Color::DarkGray)),
        area,
    );
}

/// ← / → are fixed in the viewer; Close shows the configured back (or quit) key.
fn viewer_label(button: ViewerButton, keys: &KeyMap) -> String {
    match button {
        ViewerButton::Previous => "[◁ Previous (←)]".into(),
        ViewerButton::Close => format!("[✕ Close ({})]", viewer_close_key(keys)),
        ViewerButton::Next => "[Next (→) ▷]".into(),
    }
}

/// The full-screen photo viewer, showing the selected item.
fn render_viewer(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    frame.render_widget(Clear, area);
    app.hits.push(area, Target::Viewer);
    let Some(item) = app.selected_item().cloned() else {
        return;
    };
    let mut title = item.name.clone();
    if let Some((i, n)) = app.photo_position() {
        title.push_str(&format!(" · {i}/{n}"));
    }
    let block = pane_block(title, true);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let [image, buttons] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);

    // the full-size photo; the poster stands in while it loads
    let keys = [ImageSize::Full, ImageSize::Poster].map(|size| ImageKey {
        item_id: item.id.clone(),
        size,
    });
    render_image(frame, app, &keys, image);

    let labels = ViewerButton::ALL.map(|b| viewer_label(b, &app.keys));
    let total: u16 = labels
        .iter()
        .map(|l| Span::raw(l.as_str()).width() as u16 + 2)
        .sum();
    let mut x = buttons.x + buttons.width.saturating_sub(total) / 2;
    for (button, label) in ViewerButton::ALL.into_iter().zip(labels) {
        let width = (Span::raw(label.as_str()).width() as u16)
            .min((buttons.x + buttons.width).saturating_sub(x));
        if width == 0 {
            break;
        }
        let rect = Rect::new(x, buttons.y, width, 1);
        frame.render_widget(
            Paragraph::new(Span::styled(label, Style::new().fg(Color::White))),
            rect,
        );
        app.hits.push(rect, Target::ViewerButton(button));
        x = x.saturating_add(width + 2);
    }
}

fn player_label(button: PlayerButton, paused: bool, repeat: Repeat, keys: &KeyMap) -> String {
    let text = match button {
        PlayerButton::Shuffle => "⇄ Shuffle",
        PlayerButton::Repeat => match repeat {
            Repeat::Off => "↻ Repeat: off",
            Repeat::All => "↻ Repeat: all",
            Repeat::One => "↻ Repeat: one",
        },
        PlayerButton::Previous => "◁ Prev",
        PlayerButton::SeekBack => "« 10s",
        PlayerButton::PlayPause if paused => "▶ Resume",
        PlayerButton::PlayPause => "‖ Pause",
        PlayerButton::SeekForward => "10s »",
        PlayerButton::Stop => "■ Stop",
        PlayerButton::Next => "▷ Next",
    };
    format!("{text} ({})", keys.label(button.command()))
}

/// The player bar: title and time, a clickable progress bar, and the controls.
fn render_player(frame: &mut Frame, app: &mut App, area: Rect) {
    let Some(np) = app.now_playing.clone() else {
        return;
    };
    let mut title = String::from("Now playing");
    if let Some(next) = app.queue.first() {
        title.push_str(&format!(" · next: {}", display_title(next)));
        if app.queue.len() > 1 {
            title.push_str(&format!(" (+{})", app.queue.len() - 1));
        }
    }
    if let Some(left) = app.queue_left() {
        // whole minutes, rounded up: "1m left" until the very end
        let minutes = (left / 60.0).ceil() as i64;
        title.push_str(&format!(
            " · {} left",
            format_runtime(minutes * 60 * TICKS_PER_SECOND)
        ));
    }
    let focused = matches!(app.focus, Focus::Player(_)) && !app.show_help;
    let block = pane_block(title, focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height < 3 || inner.width < 10 {
        return;
    }
    let [info, bar, buttons] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .areas(inner);

    // title … position / duration
    let time = match np.duration {
        Some(d) => format!("{} / {}", format_time(np.position), format_time(d)),
        None => format_time(np.position),
    };
    let icon = if np.paused { "‖" } else { "▶" };
    // the server converts the stream (e.g. above `max_bitrate`): worth knowing, quietly
    let note = if np.method == Some(crate::api::playback::PlayMethod::Transcode) {
        "transcoding · "
    } else {
        ""
    };
    let [title_area, time_area] = Layout::horizontal([
        Constraint::Min(0),
        Constraint::Length((note.chars().count() + time.chars().count()) as u16 + 1),
    ])
    .areas(info);
    // music: the title opens the album, the artist opens the artist
    let bold = Style::new().fg(Color::White).add_modifier(Modifier::BOLD);
    let item = &np.item;
    let mut spans = vec![Span::styled(format!("{icon} "), bold)];
    let mut parts: Vec<(String, Style, Option<Target>)> = Vec::new();
    if is_audio(item) {
        let album = item
            .album_link()
            .map(|_| Target::AlbumLink(LinkFrom::Playing));
        parts.push((
            item.name.clone(),
            if album.is_some() { link(bold) } else { bold },
            album,
        ));
        if let Some(name) = item.album_artist.clone().filter(|a| !a.is_empty()) {
            parts.push((" — ".into(), bold, None));
            let artist = item
                .artist_link()
                .map(|_| Target::ArtistLink(LinkFrom::Playing));
            parts.push((
                name,
                if artist.is_some() { link(bold) } else { bold },
                artist,
            ));
        }
    } else {
        parts.push((np.title.clone(), bold, None));
    }
    let right = title_area.x + title_area.width;
    let mut x = title_area.x + text_width(&format!("{icon} "));
    for (text, style, target) in parts {
        let width = text_width(&text);
        if let Some(target) = target {
            let visible = width.min(right.saturating_sub(x));
            if visible > 0 {
                app.hits
                    .push(Rect::new(x, title_area.y, visible, 1), target);
            }
        }
        x = x.saturating_add(width);
        spans.push(Span::styled(text, style));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), title_area);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(note, Style::new().fg(Color::DarkGray)),
            Span::styled(time, Style::new().fg(Color::Gray)),
        ])),
        time_area,
    );

    // progress bar
    let ratio = np
        .duration
        .filter(|d| *d > 0.0)
        .map_or(0.0, |d| (np.position / d).clamp(0.0, 1.0));
    let filled = (ratio * f64::from(bar.width)).round() as usize;
    let rest = (bar.width as usize).saturating_sub(filled);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("━".repeat(filled), Style::new().fg(ACCENT)),
            Span::styled("─".repeat(rest), Style::new().fg(Color::DarkGray)),
        ])),
        bar,
    );
    app.hits.push(bar, Target::Progress);

    // controls, wrapping to a second line if needed
    let (mut x, mut y) = (buttons.x, buttons.y);
    let right = buttons.x + buttons.width;
    for button in PlayerButton::ALL {
        let label = player_label(button, np.paused, app.repeat, &app.keys);
        let full = Span::raw(label.as_str()).width() as u16;
        if x > buttons.x && x + full > right && y + 1 < buttons.y + buttons.height {
            x = buttons.x;
            y += 1;
        }
        let width = full.min(right.saturating_sub(x));
        if width == 0 {
            break;
        }
        let active = match button {
            PlayerButton::Shuffle => app.shuffle,
            PlayerButton::Repeat => app.repeat != Repeat::Off,
            _ => false,
        };
        let style = if app.focus == Focus::Player(button) && !app.show_help {
            Style::new()
                .fg(Color::Black)
                .bg(ACCENT)
                .add_modifier(Modifier::BOLD)
        } else if active {
            Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(Color::White)
        };
        let rect = Rect::new(x, y, width, 1);
        frame.render_widget(Paragraph::new(Span::styled(label, style)), rect);
        app.hits.push(rect, Target::PlayerButton(button));
        x = x.saturating_add(width + 2);
    }
}

fn render_status(frame: &mut Frame, app: &App, area: Rect) {
    let level = app.level();
    let mut right = String::new();
    if let Some(level) = level.filter(|l| !l.items.is_empty()) {
        let total = level.total.map_or(String::from("?"), |t| t.to_string());
        right.push_str(&format!("{}/{total}  ", level.selected + 1));
    }
    right.push_str(&format!(
        "{} help  {} quit ",
        app.keys.label(Command::Help),
        app.keys.label(Command::Quit)
    ));
    let right_width = Span::raw(right.as_str()).width() as u16;
    let [left_area, right_area] =
        Layout::horizontal([Constraint::Min(0), Constraint::Length(right_width)]).areas(area);

    if let Some(text) = &app.search {
        let line = Line::from(vec![
            Span::styled(
                " Search: ",
                Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::raw(text.clone()),
            Span::styled("▏", Style::new().fg(ACCENT)),
            Span::styled(
                "   Enter search · Esc cancel",
                Style::new().fg(Color::DarkGray),
            ),
        ]);
        frame.render_widget(Paragraph::new(line), area);
        return;
    }
    let (text, style) = match (&app.status, level) {
        (Some(s), _) => (
            s.text.clone(),
            match s.kind {
                StatusKind::Error => Style::new().fg(Color::White).bg(Color::Red),
                StatusKind::Info => Style::new().fg(ACCENT),
            },
        ),
        (None, Some(l)) if l.loading => ("Loading…".into(), Style::new().fg(Color::Gray)),
        _ => (String::new(), Style::new()),
    };
    frame.render_widget(Paragraph::new(format!(" {text}")).style(style), left_area);
    frame.render_widget(
        Paragraph::new(right).style(Style::new().fg(Color::Gray)),
        right_area,
    );
}

fn render_help(frame: &mut Frame, app: &mut App) {
    let screen = frame.area();
    let bindings = help_lines(&app.keys);
    let key_width = bindings
        .iter()
        .map(|(k, _)| k.chars().count())
        .max()
        .unwrap_or(0);
    let mut lines: Vec<Line> = bindings
        .into_iter()
        .map(|(keys, what)| {
            Line::from(vec![
                Span::styled(
                    format!(" {keys:<key_width$}  "),
                    Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
                ),
                Span::raw(what),
            ])
        })
        .collect();
    lines.push(Line::raw(""));
    lines.push(Line::styled(
        " Buttons can be clicked; each shows its key.",
        Style::new().fg(Color::Gray),
    ));
    let width = (lines.iter().map(Line::width).max().unwrap_or(0) as u16 + 4).min(screen.width);
    let height = (lines.len() as u16 + 2).min(screen.height);
    // Short screens: the help scrolls (↑ ↓, PgUp/PgDn, wheel).
    let visible = height.saturating_sub(2) as usize;
    let max_scroll = lines.len().saturating_sub(visible) as u16;
    app.help_scroll = app.help_scroll.min(max_scroll);
    let more = match (app.help_scroll > 0, app.help_scroll < max_scroll) {
        (true, true) => " ↑ more ↓ ",
        (true, false) => " ↑ more ",
        (false, true) => " ↓ more ",
        (false, false) => "",
    };
    let area = Rect::new(
        screen.x + (screen.width - width) / 2,
        screen.y + (screen.height - height) / 2,
        width,
        height,
    );
    frame.render_widget(Clear, area);
    let block = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::new().fg(ACCENT))
        .title(format!(
            " Help: {} or {} to close ",
            app.keys.label(Command::Back),
            app.keys.label(Command::Help)
        ));
    let block = if more.is_empty() {
        block
    } else {
        block.title_bottom(Line::from(more).right_aligned())
    };
    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .scroll((app.help_scroll, 0)),
        area,
    );
    // The overlay is modal: it catches every click (a click closes it).
    app.hits.push(screen, Target::Help);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::action::Action;
    use crate::tui::app::tests::{deliver, fixture, started};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn draw(app: &mut App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| render(f, app)).unwrap();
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

    /// Cells painted in the test image's red (as foreground or background).
    fn red_cells(app: &mut App) -> usize {
        let mut terminal = Terminal::new(TestBackend::new(110, 30)).unwrap();
        terminal.draw(|f| render(f, app)).unwrap();
        let red = Color::Rgb(200, 30, 30);
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .filter(|c| c.bg == red || c.fg == red)
            .count()
    }

    fn movies_app() -> App {
        let mut app = started();
        let fx = app.handle_action(Action::Open);
        deliver(&mut app, fx, fixture("movies"));
        app
    }

    #[test]
    fn renders_shell_list_details_and_buttons() {
        let mut app = movies_app();
        app.handle_action(Action::Down); // Paprika: unplayed, not favorite
        let screen = draw(&mut app, 110, 24);
        assert!(screen.contains("jellyfin-tui"), "{screen}");
        assert!(screen.contains("alice @ http://jf.lan:8096"), "{screen}");
        assert!(screen.contains("Home › Movies"), "{screen}");
        assert!(screen.contains("The Matrix"), "{screen}");
        assert!(screen.contains("Trilogy"), "{screen}");
        assert!(screen.contains("2006"), "{screen}");
        assert!(screen.contains("1h 31m"), "{screen}");
        assert!(screen.contains("★ 7.7"), "{screen}");
        assert!(screen.contains("Resume at 20:00"), "{screen}");
        assert!(screen.contains("A research psychologist"), "{screen}");
        // Paprika has a resume position: Resume, plus a From start button
        assert!(screen.contains("[▶ Resume (p)]"), "{screen}");
        assert!(screen.contains("[⟲ From start (P)]"), "{screen}");
        assert!(screen.contains("[✓ Mark played (w)]"), "{screen}");
        assert!(screen.contains("[★ Favorite (f)]"), "{screen}");
        assert!(screen.contains("2/3"), "{screen}");
        assert!(screen.contains("? help"), "{screen}");
    }

    #[test]
    fn button_labels_follow_item_state() {
        let mut app = movies_app(); // The Matrix: played, favorite
        let screen = draw(&mut app, 110, 24);
        assert!(screen.contains("[✓ Mark unplayed (w)]"), "{screen}");
        assert!(screen.contains("[★ Unfavorite (f)]"), "{screen}");
        assert!(screen.contains("✓ Played"), "{screen}");
    }

    #[test]
    fn render_records_hit_regions_for_rows_and_buttons() {
        let mut app = movies_app();
        draw(&mut app, 110, 24);
        let row = app.hits.rect_of(Target::ListRow(2)).unwrap();
        assert_eq!(app.hits.at(row.x + 1, row.y), Some(Target::ListRow(2)));
        for button in app.visible_buttons() {
            let rect = app.hits.rect_of(Target::Button(button)).unwrap();
            assert_eq!(app.hits.at(rect.x, rect.y), Some(Target::Button(button)));
            assert_eq!(
                rect.width as usize,
                Span::raw(button_label(button, app.selected_item(), &app.keys)).width()
            );
        }
        // the list border belongs to the list pane, not to a row
        assert_eq!(app.hits.at(0, 1), Some(Target::List));
    }

    #[test]
    fn focus_indicator_moves_to_buttons() {
        let mut app = movies_app();
        let screen = draw(&mut app, 110, 24);
        assert!(screen.contains("▶ Movies"), "{screen}");
        app.handle_action(Action::FocusNext);
        let screen = draw(&mut app, 110, 24);
        assert!(!screen.contains("▶ Movies"), "{screen}");
        assert!(screen.contains("▶ Actions"), "{screen}");
        let terminal_buffer_style = {
            let mut terminal = Terminal::new(TestBackend::new(110, 24)).unwrap();
            terminal.draw(|f| render(f, &mut app)).unwrap();
            let rect = app.hits.rect_of(Target::Button(Button::Play)).unwrap();
            terminal.backend().buffer()[(rect.x, rect.y)].style()
        };
        assert_eq!(terminal_buffer_style.bg, Some(ACCENT));
    }

    #[test]
    fn help_overlay_lists_bindings_and_captures_clicks() {
        let mut app = movies_app();
        app.handle_action(Action::Help);
        let screen = draw(&mut app, 110, 40);
        assert!(screen.contains("Help"), "{screen}");
        assert!(screen.contains("Tab / Shift+Tab"), "{screen}");
        assert!(screen.contains("toggle this help"), "{screen}");
        assert_eq!(app.hits.at(1, 3), Some(Target::Help));
    }

    #[test]
    fn loading_error_and_tiny_terminals_render() {
        let mut app = App::new("http://x", "bob");
        let _ = app.start();
        let screen = draw(&mut app, 80, 20);
        assert!(screen.contains("Loading…"), "{screen}");
        // never panics on tiny sizes, help included
        app.handle_action(Action::Help);
        for (w, h) in [(1, 1), (10, 3), (20, 5)] {
            draw(&mut app, w, h);
        }
    }

    #[test]
    fn list_scrolls_to_keep_selection_visible() {
        assert_eq!(scroll_offset(0, 5, 10), 0);
        assert_eq!(scroll_offset(0, 10, 10), 1);
        assert_eq!(scroll_offset(5, 2, 10), 2);
        assert_eq!(scroll_offset(3, 0, 0), 0);
    }

    #[test]
    fn formats_runtime_and_position() {
        assert_eq!(format_runtime(81_600_000_000), "2h 16m");
        assert_eq!(format_runtime(26_400_000_000), "44m");
        assert_eq!(format_position(12_000_000_000), "20:00");
        assert_eq!(format_position(372_300_000_000), "10:20:30");
    }

    #[test]
    fn player_bar_says_when_the_server_transcodes() {
        use crate::api::playback::PlayMethod;
        use crate::player::PlaybackEvent;
        let starting = |method| {
            crate::tui::app::AppEvent::Playback(PlaybackEvent::Starting {
                method,
                media_source_id: "src".into(),
            })
        };
        let mut app = movies_app();
        app.handle_action(Action::Play);
        app.handle_event(starting(PlayMethod::DirectPlay));
        assert!(!draw(&mut app, 110, 24).contains("transcoding"));
        app.handle_event(starting(PlayMethod::Transcode));
        let out = draw(&mut app, 110, 24);
        assert!(out.contains("transcoding · 0:00"), "{out}");
    }

    #[test]
    fn player_bar_shows_title_time_controls_and_is_clickable() {
        let mut app = movies_app();
        let out = draw(&mut app, 110, 24);
        assert!(!out.contains("Now playing"), "no player bar while idle");

        app.handle_action(Action::Play);
        app.handle_event(crate::tui::app::AppEvent::Playback(
            crate::player::PlaybackEvent::Position {
                position: 65.0,
                duration: Some(600.0),
                paused: true,
            },
        ));
        let out = draw(&mut app, 110, 24);
        assert!(out.contains("Now playing"), "{out}");
        assert!(out.contains("1:05 / 10:00"), "{out}");
        assert!(out.contains("▶ Resume (x)"), "paused shows Resume\n{out}");
        assert!(out.contains("▷ Next (n)"), "{out}");
        assert!(app.hits.rect_of(Target::Progress).is_some());
        assert!(
            app.hits
                .rect_of(Target::PlayerButton(PlayerButton::Stop))
                .is_some()
        );
    }

    #[test]
    fn photos_render_in_details_and_viewer() {
        use crate::tui::app::{AppEvent, Effect};
        use crate::tui::images::Images;
        let mut app = started();
        app.images = Images::new(Some(ratatui_image::picker::Picker::halfblocks()));
        let fx = app.handle_action(Action::Open);
        let photo = BaseItem {
            id: "p0".into(),
            name: "Beach".into(),
            item_type: Some("Photo".into()),
            ..Default::default()
        };
        deliver(
            &mut app,
            fx,
            crate::api::models::ItemsResult {
                items: vec![photo],
                total_record_count: 1,
            },
        );
        // requested but not there yet
        app.image_effects();
        assert!(draw(&mut app, 110, 30).contains("Loading image…"));

        let poster = ImageKey {
            item_id: "p0".into(),
            size: ImageSize::Poster,
        };
        let mut img = image::RgbImage::new(600, 600);
        for p in img.pixels_mut() {
            *p = image::Rgb([200, 30, 30]);
        }
        app.handle_event(AppEvent::Image {
            key: poster,
            result: Ok(Box::new(image::DynamicImage::ImageRgb8(img))),
        });
        let out = draw(&mut app, 110, 30);
        assert!(!out.contains("Loading image…"), "{out}");
        let details = red_cells(&mut app);
        assert!(details > 20, "image drawn ({details} cells)\n{out}");

        // viewer: full-screen, poster stands in until the full image arrives
        app.handle_action(Action::Play);
        assert!(matches!(
            app.image_effects()[..],
            [Effect::WaitImage { .. }]
        ));
        let out = draw(&mut app, 110, 30);
        assert!(out.contains("Beach · 1/1"), "{out}");
        assert!(out.contains("[✕ Close (Esc)]"), "{out}");
        let viewer = red_cells(&mut app);
        assert!(
            viewer > details,
            "poster stands in, larger: {viewer} cells\n{out}"
        );
        assert!(
            app.hits
                .rect_of(Target::ViewerButton(ViewerButton::Next))
                .is_some()
        );
    }

    #[test]
    fn tracks_borrow_the_album_cover_and_show_artist_and_album() {
        use crate::tui::app::{AppEvent, Effect};
        use crate::tui::images::Images;
        let mut app = started();
        app.images = Images::new(Some(ratatui_image::picker::Picker::halfblocks()));
        let fx = app.handle_action(Action::Open);
        let track = |i: usize| BaseItem {
            id: format!("t{i}"),
            name: format!("Song {i}"),
            item_type: Some("Audio".into()),
            album: Some("Blue Album".into()),
            album_artist: Some("Band".into()),
            album_id: Some("al1".into()),
            album_primary_image_tag: Some("tag".into()),
            index_number: Some(i as i32),
            ..Default::default()
        };
        deliver(
            &mut app,
            fx,
            crate::api::models::ItemsResult {
                items: vec![track(1), track(2)],
                total_record_count: 2,
            },
        );
        let cover = ImageKey {
            item_id: "al1".into(),
            size: ImageSize::Poster,
        };
        assert_eq!(
            app.image_effects(),
            vec![Effect::WaitImage { key: cover.clone() }]
        );
        app.handle_event(AppEvent::ImageDue(cover.clone()));
        app.handle_event(AppEvent::Image {
            key: cover,
            result: Ok(Box::new(image::DynamicImage::new_rgb8(600, 600))),
        });
        let out = draw(&mut app, 110, 30);
        assert!(out.contains("Band · Blue Album (track 1)"), "{out}");
        assert!(!out.contains("Loading image…"), "{out}");
        // the next track of the same album reuses the cached cover
        app.handle_action(Action::Down);
        assert!(app.image_effects().is_empty());
    }

    #[test]
    fn header_search_button_and_search_box() {
        let mut app = movies_app();
        let out = draw(&mut app, 110, 24);
        assert!(out.contains("[/ Search]"), "{out}");
        assert!(app.hits.rect_of(Target::SearchButton).is_some());
        app.handle_action(Action::Search);
        app.handle_text(crate::tui::app::TextKey::Char('x'));
        let out = draw(&mut app, 110, 24);
        assert!(out.contains("Search: x▏"), "{out}");
        assert!(out.contains("Enter search · Esc cancel"), "{out}");
    }

    /// Every bindable command on a long key (`Ctrl+Alt+F1`, …).
    fn long_keys() -> KeyMap {
        use crate::config::KeyList;
        let names = ["F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10"];
        let config = Command::all()
            .enumerate()
            .map(|(i, c)| {
                let mods =
                    ["ctrl+alt+", "ctrl+shift+", "alt+shift+", "ctrl+alt+shift+"][i / names.len()];
                let key = format!("{mods}{}", names[i % names.len()]);
                (c.name().to_string(), KeyList::One(key))
            })
            .collect();
        KeyMap::from_config(&config).unwrap()
    }

    #[test]
    fn all_action_buttons_stay_whole_on_narrow_screens() {
        for keys in [KeyMap::default(), long_keys()] {
            let mut app = movies_app(); // long labels: Mark unplayed, Unfavorite
            app.keys = keys;
            for width in [80, 110, 160] {
                let screen = draw(&mut app, width, 24);
                for button in app.visible_buttons() {
                    let label = button_label(button, app.selected_item(), &app.keys);
                    assert!(screen.contains(&label), "{width} cols: {label}\n{screen}");
                }
            }
        }
    }

    #[test]
    fn player_bar_wraps_and_shows_shuffle_and_repeat() {
        for keys in [KeyMap::default(), long_keys()] {
            let mut app = movies_app();
            app.keys = keys;
            app.handle_action(Action::Down); // a movie
            app.handle_action(Action::Down);
            app.handle_action(Action::Up);
            app.handle_action(Action::Play);
            app.handle_action(Action::CycleRepeat);
            for width in [80, 110] {
                let out = draw(&mut app, width, 30);
                for button in PlayerButton::ALL {
                    let label = player_label(button, false, app.repeat, &app.keys);
                    assert!(out.contains(&label), "{width} cols: {label}\n{out}");
                }
                assert!(out.contains("↻ Repeat: all ("), "{out}");
            }
        }
        let mut app = movies_app();
        app.handle_action(Action::Play);
        app.handle_action(Action::CycleRepeat);
        assert!(draw(&mut app, 110, 30).contains("↻ Repeat: all (R)"));
    }

    #[test]
    fn labels_show_the_configured_keys() {
        use crate::config::KeyList;
        let config = [
            ("play", KeyList::Many(vec!["Enter".into(), "p".into()])),
            ("activate", KeyList::One("Space".into())),
            ("mark_played", KeyList::One("ctrl+w".into())),
            ("next", KeyList::Many(vec!["N".into(), "Right".into()])),
            ("open", KeyList::One("l".into())),
            ("pause", KeyList::One("Space".into())),
            ("search", KeyList::One("ctrl+f".into())),
            ("sort", KeyList::One("F2".into())),
            ("filter", KeyList::One("F3".into())),
            ("quit", KeyList::One("ctrl+q".into())),
            ("help", KeyList::One("F1".into())),
            (
                "back",
                KeyList::Many(vec!["Backspace".into(), "Esc".into()]),
            ),
        ];
        let config = config
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect();
        // Space for both activate and pause is a conflict…
        let err = KeyMap::from_config(&config).unwrap_err();
        assert!(
            err.to_string()
                .contains("\"Space\" is bound to both activate and pause")
        );
        // …so pause gets its own key
        let mut config = config;
        config.insert("pause".into(), KeyList::One("ctrl+p".into()));
        let mut app = movies_app();
        app.keys = KeyMap::from_config(&config).unwrap();
        let out = draw(&mut app, 110, 24);
        assert!(out.contains("[▶ Play (Enter)]"), "{out}");
        assert!(out.contains("[✓ Mark unplayed (Ctrl+W)]"), "{out}");
        assert!(
            out.contains("[★ Unfavorite (f)]"),
            "unchanged default\n{out}"
        );
        assert!(out.contains("[Ctrl+F Search]"), "{out}");
        assert!(out.contains("[♫ e] [⇅ F2] [⚲ Filter (F3)]"), "{out}");
        let wide = draw(&mut app, 200, 24);
        assert!(
            wide.contains("[♫ Genres (e)] [⇅ Name ↑ (F2)] [⚲ Filter (F3)]"),
            "{wide}"
        );
        assert!(out.contains("F1 help  Ctrl+Q quit"), "{out}");

        app.handle_action(Action::Play);
        let out = draw(&mut app, 110, 30);
        assert!(out.contains("▷ Next (N)"), "{out}");
        assert!(out.contains("‖ Pause (Ctrl+P)"), "{out}");

        app.handle_action(Action::Help);
        let out = draw(&mut app, 110, 40);
        assert!(out.contains("Help: Backspace or F1 to close"), "{out}");
        assert!(out.contains("N / →"), "{out}");
        assert!(out.contains("Ctrl+Q / Ctrl+C"), "{out}");
    }

    #[test]
    fn list_header_has_sort_and_filter_buttons() {
        let mut app = movies_app();
        let out = draw(&mut app, 200, 24);
        assert!(
            out.contains("[♫ Genres (e)] [⇅ Name ↑ (o)] [⚲ Filter (F)]"),
            "{out}"
        );
        let out = draw(&mut app, 110, 24);
        assert!(out.contains("[♫ e] [⇅ o] [⚲ Filter (F)]"), "{out}");
        let genres = app.hits.rect_of(Target::GenresButton).unwrap();
        assert_eq!(app.hits.at(genres.x, genres.y), Some(Target::GenresButton));
        let sort = app.hits.rect_of(Target::SortButton).unwrap();
        let filter = app.hits.rect_of(Target::FilterButton).unwrap();
        assert_eq!(app.hits.at(sort.x + 1, sort.y), Some(Target::SortButton));
        assert_eq!(
            app.hits.at(filter.x + 1, filter.y),
            Some(Target::FilterButton)
        );

        // the menu opens over everything and is drawn
        app.handle_action(Action::SortMenu);
        let out = draw(&mut app, 110, 24);
        assert!(out.contains("Sort by") && out.contains("(●) Name"), "{out}");

        // narrow: short labels
        app.menu = None;
        let out = draw(&mut app, 60, 24);
        assert!(out.contains("[⇅ o] [⚲ F]"), "{out}");
        let out = draw(&mut app, 80, 24);
        assert!(out.contains("[♫ e] [⇅ o] [⚲ F]"), "{out}");
        // the home screen has none
        let mut home = crate::tui::app::tests::started();
        let out = draw(&mut home, 110, 24);
        assert!(!out.contains("(o)]"), "{out}");
    }

    #[test]
    fn a_filtered_empty_list_says_so() {
        use crate::api::models::ItemsResult;
        let mut app = movies_app();
        app.handle_action(Action::FilterMenu);
        let fx = app.menu_key(ratatui::crossterm::event::KeyEvent::from(
            ratatui::crossterm::event::KeyCode::Down,
        ));
        assert!(fx.is_empty());
        let fx = app.menu_key(ratatui::crossterm::event::KeyEvent::from(
            ratatui::crossterm::event::KeyCode::Enter,
        ));
        let fetch: Vec<_> = fx
            .into_iter()
            .filter(|e| matches!(e, crate::tui::app::Effect::Fetch { .. }))
            .collect();
        crate::tui::app::tests::deliver(
            &mut app,
            fetch,
            ItemsResult {
                items: Vec::new(),
                total_record_count: 0,
            },
        );
        app.menu = None;
        let out = draw(&mut app, 110, 24);
        assert!(
            out.contains("Nothing matches the filters (Unplayed)"),
            "{out}"
        );
        assert!(out.contains("[⚲ Unplayed (F)]"), "{out}");
    }

    #[test]
    fn artist_and_album_are_clickable_in_details_and_player() {
        use crate::api::models::NameIdPair;
        use crate::tui::hit::{ClickTracker, DOUBLE_CLICK};
        use crate::tui::input::mouse_to_action;
        let song = BaseItem {
            id: "t1".into(),
            name: "Song".into(),
            item_type: Some("Audio".into()),
            media_type: Some("Audio".into()),
            album: Some("Blue Album".into()),
            album_id: Some("al1".into()),
            album_artist: Some("Band".into()),
            album_artists: vec![NameIdPair {
                name: "Band".into(),
                id: "ar1".into(),
            }],
            index_number: Some(1),
            ..Default::default()
        };
        let mut app = crate::tui::app::tests::showing(vec![song]);
        app.handle_action(Action::Play);
        let out = draw(&mut app, 110, 30);
        assert!(out.contains("Band · Blue Album (track 1)"), "{out}");
        assert!(out.contains("▶ Song — Band"), "{out}");

        let mut clicks = ClickTracker::new(DOUBLE_CLICK);
        let mut click_on = |target: Target| {
            let rect = app
                .hits
                .rect_of(target)
                .unwrap_or_else(|| panic!("{target:?}\n{out}"));
            let event = ratatui::crossterm::event::MouseEvent {
                kind: ratatui::crossterm::event::MouseEventKind::Down(
                    ratatui::crossterm::event::MouseButton::Left,
                ),
                column: rect.x,
                row: rect.y,
                modifiers: ratatui::crossterm::event::KeyModifiers::NONE,
            };
            mouse_to_action(event, &app.hits, &mut clicks, std::time::Instant::now())
        };
        for (target, action) in [
            (
                Target::AlbumLink(LinkFrom::Selected),
                Action::GoToAlbum(Some(LinkFrom::Selected)),
            ),
            (
                Target::ArtistLink(LinkFrom::Selected),
                Action::GoToArtist(Some(LinkFrom::Selected)),
            ),
            (
                Target::AlbumLink(LinkFrom::Playing),
                Action::GoToAlbum(Some(LinkFrom::Playing)),
            ),
            (
                Target::ArtistLink(LinkFrom::Playing),
                Action::GoToArtist(Some(LinkFrom::Playing)),
            ),
        ] {
            assert_eq!(click_on(target), Some(action), "{target:?}");
        }
        // the artist link covers exactly "Band" on the details line
        let artist = app
            .hits
            .rect_of(Target::ArtistLink(LinkFrom::Selected))
            .unwrap();
        assert_eq!(artist.width, 4);
        let album = app
            .hits
            .rect_of(Target::AlbumLink(LinkFrom::Selected))
            .unwrap();
        assert_eq!(album.width, "Blue Album".len() as u16);

        // a movie has no links
        let mut movies = movies_app();
        draw(&mut movies, 110, 30);
        assert!(
            movies
                .hits
                .rect_of(Target::ArtistLink(LinkFrom::Selected))
                .is_none()
        );
    }

    #[test]
    fn help_scrolls_on_short_screens() {
        let mut app = movies_app();
        app.handle_action(Action::Help);
        let screen = draw(&mut app, 120, 24);
        assert!(screen.contains("move up"), "{screen}");
        assert!(screen.contains("↓ more"), "{screen}");
        assert!(!screen.contains("toggle this help"), "{screen}");
        app.handle_action(Action::End);
        let screen = draw(&mut app, 120, 24);
        assert!(
            screen.contains("toggle this help") && screen.contains("quit"),
            "{screen}"
        );
        assert!(!screen.contains("move up"), "{screen}");
        assert!(screen.contains("↑ more"), "{screen}");
        // tall enough: no scrolling, no hint
        app.handle_action(Action::Help);
        app.handle_action(Action::Help);
        let screen = draw(&mut app, 120, 60);
        assert!(!screen.contains("more"), "{screen}");
    }

    #[test]
    fn genres_in_details_are_clickable() {
        use crate::api::models::NameIdPair;
        use crate::tui::hit::{ClickTracker, DOUBLE_CLICK};
        use crate::tui::input::mouse_to_action;
        let song = BaseItem {
            id: "t1".into(),
            name: "Song".into(),
            item_type: Some("Audio".into()),
            genres: vec!["Rock".into(), "Pop".into()],
            genre_items: vec![
                NameIdPair {
                    name: "Rock".into(),
                    id: "g1".into(),
                },
                NameIdPair {
                    name: "Pop".into(),
                    id: "g2".into(),
                },
            ],
            ..Default::default()
        };
        let mut app = crate::tui::app::tests::showing(vec![song]);
        let out = draw(&mut app, 110, 30);
        assert!(out.contains("Genres: Rock, Pop"), "{out}");
        let mut clicks = ClickTracker::new(DOUBLE_CLICK);
        for (i, name) in ["Rock", "Pop"].into_iter().enumerate() {
            let target = Target::GenreLink(LinkFrom::Selected, i);
            let rect = app.hits.rect_of(target).unwrap_or_else(|| panic!("{out}"));
            assert_eq!(rect.width as usize, name.len(), "{name}");
            let event = ratatui::crossterm::event::MouseEvent {
                kind: ratatui::crossterm::event::MouseEventKind::Down(
                    ratatui::crossterm::event::MouseButton::Left,
                ),
                column: rect.x + rect.width - 1,
                row: rect.y,
                modifiers: ratatui::crossterm::event::KeyModifiers::NONE,
            };
            assert_eq!(
                mouse_to_action(event, &app.hits, &mut clicks, std::time::Instant::now()),
                Some(Action::GoToGenre(Some(LinkFrom::Selected), Some(i)))
            );
            clicks = ClickTracker::new(DOUBLE_CLICK);
        }
        // names without ids (older servers): shown, not clickable
        let song = BaseItem {
            id: "t1".into(),
            name: "Song".into(),
            genres: vec!["Jazz".into()],
            ..Default::default()
        };
        let mut app = crate::tui::app::tests::showing(vec![song]);
        let out = draw(&mut app, 110, 30);
        assert!(out.contains("Genres: Jazz"), "{out}");
        assert!(
            app.hits
                .rect_of(Target::GenreLink(LinkFrom::Selected, 0))
                .is_none()
        );
    }

    #[test]
    fn totals_in_the_list_title_and_the_player() {
        use crate::api::models::TICKS_PER_SECOND;
        let tracks = (0..3)
            .map(|i| BaseItem {
                id: format!("t{i}"),
                name: format!("Track {i}"),
                item_type: Some("Audio".into()),
                media_type: Some("Audio".into()),
                run_time_ticks: Some(180 * TICKS_PER_SECOND),
                album_id: Some("al1".into()),
                index_number: Some(i),
                ..Default::default()
            })
            .collect();
        let mut app = crate::tui::app::tests::showing(tracks);
        let out = draw(&mut app, 110, 30);
        assert!(out.contains("Movies · 3 tracks · 9m"), "{out}");
        app.handle_action(Action::Play);
        let np = app.now_playing.as_mut().unwrap();
        np.duration = Some(180.0);
        np.position = 61.0;
        let out = draw(&mut app, 110, 30);
        // 119 s + 2 × 180 s = 7 min 59 s → rounded up
        assert!(out.contains("(+1) · 8m left"), "{out}");

        let album = BaseItem {
            id: "al1".into(),
            name: "Blue Album".into(),
            item_type: Some("MusicAlbum".into()),
            is_folder: Some(true),
            run_time_ticks: Some(3125 * TICKS_PER_SECOND),
            ..Default::default()
        };
        let mut app = crate::tui::app::tests::showing(vec![album]);
        let out = draw(&mut app, 110, 30);
        assert!(out.contains("52m total"), "{out}");
    }
}
