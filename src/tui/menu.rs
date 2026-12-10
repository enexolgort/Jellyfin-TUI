//! A small modal menu: a titled list of choices, driven by keyboard or mouse.
//!
//! It knows nothing about what the rows mean: choosing a row returns its index
//! and the caller decides what happens (close, update the rows, open another menu).

use super::ui::ACCENT;
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};

/// The marker in front of a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    None,
    /// One of several exclusive choices.
    Radio(bool),
    /// An independent on/off choice.
    Check(bool),
    /// Opens another menu.
    Submenu,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuRow {
    pub label: String,
    pub mark: Mark,
}

impl MenuRow {
    pub fn new(label: impl Into<String>, mark: Mark) -> Self {
        Self {
            label: label.into(),
            mark,
        }
    }

    fn text(&self) -> String {
        match self.mark {
            Mark::None => format!("    {}", self.label),
            Mark::Radio(on) => format!("({}) {}", if on { "●" } else { " " }, self.label),
            Mark::Check(on) => format!("[{}] {}", if on { "✓" } else { " " }, self.label),
            Mark::Submenu => format!("    {} ▸", self.label),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuOutcome {
    /// The row with this index was chosen (Enter, Space or a click).
    Chosen(usize),
    /// Esc, or a click outside the menu.
    Close,
}

const HINT: &str = "Enter: choose · Esc: close";

#[derive(Debug, Clone)]
pub struct Menu {
    pub title: String,
    rows: Vec<MenuRow>,
    selected: usize,
    offset: usize,
    /// Where it was last drawn: the dialog and one rect per visible row.
    area: Option<Rect>,
    row_rects: Vec<(Rect, usize)>,
}

impl Menu {
    pub fn new(title: impl Into<String>, rows: Vec<MenuRow>) -> Self {
        Self {
            title: title.into(),
            rows,
            selected: 0,
            offset: 0,
            area: None,
            row_rects: Vec::new(),
        }
    }

    pub fn with_selected(mut self, index: usize) -> Self {
        self.selected = index.min(self.rows.len().saturating_sub(1));
        self
    }

    #[cfg(test)]
    pub fn selected(&self) -> usize {
        self.selected
    }

    #[cfg(test)]
    pub fn rows(&self) -> &[MenuRow] {
        &self.rows
    }

    /// Replace the rows (e.g. after a check box changed), keeping the selection.
    pub fn set_rows(&mut self, rows: Vec<MenuRow>) {
        self.rows = rows;
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
    }

    fn select(&mut self, index: usize) {
        self.selected = index.min(self.rows.len().saturating_sub(1));
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Option<MenuOutcome> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return Some(MenuOutcome::Close);
        }
        let last = self.rows.len().saturating_sub(1);
        match key.code {
            KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => {
                self.select(self.selected.checked_sub(1).unwrap_or(last));
            }
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                self.select(if self.selected >= last {
                    0
                } else {
                    self.selected + 1
                });
            }
            KeyCode::Home | KeyCode::Char('g') => self.select(0),
            KeyCode::End | KeyCode::Char('G') => self.select(last),
            KeyCode::PageUp => self.select(self.selected.saturating_sub(10)),
            KeyCode::PageDown => self.select(self.selected + 10),
            KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Char('l') | KeyCode::Right
                if !self.rows.is_empty() =>
            {
                return Some(MenuOutcome::Chosen(self.selected));
            }
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('h') | KeyCode::Left => {
                return Some(MenuOutcome::Close);
            }
            _ => {}
        }
        None
    }

    /// A left click: a row chooses it, outside the menu closes it.
    pub fn click(&mut self, col: u16, row: u16) -> Option<MenuOutcome> {
        let inside =
            |r: &Rect| col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height;
        if let Some(&(_, index)) = self.row_rects.iter().find(|(r, _)| inside(r)) {
            self.select(index);
            return Some(MenuOutcome::Chosen(index));
        }
        match self.area {
            Some(area) if inside(&area) => None,
            _ => Some(MenuOutcome::Close),
        }
    }

    pub fn scroll(&mut self, down: bool) {
        if down {
            self.select(self.selected + 1);
        } else {
            self.select(self.selected.saturating_sub(1));
        }
    }

    /// Draw centred in `area`.
    pub fn render(&mut self, frame: &mut Frame, area: Rect) {
        let texts: Vec<String> = self.rows.iter().map(MenuRow::text).collect();
        let widest = texts
            .iter()
            .map(|t| Span::raw(t.as_str()).width())
            .chain([
                Span::raw(HINT).width(),
                Span::raw(self.title.as_str()).width() + 2,
            ])
            .max()
            .unwrap_or(0) as u16;
        // borders (2) + padding (2)
        let width = (widest + 4).max(30).min(area.width);
        // borders (2) + rows + spacer and hint (2)
        let height = (self.rows.len() as u16 + 4).min(area.height);
        let dialog = Rect::new(
            area.x + (area.width - width) / 2,
            area.y + (area.height - height) / 2,
            width,
            height,
        );
        self.area = Some(dialog);
        self.row_rects.clear();
        frame.render_widget(Clear, dialog);
        let block = Block::bordered()
            .border_type(BorderType::Thick)
            .border_style(Style::new().fg(ACCENT))
            .title(Span::styled(
                format!(" {} ", self.title),
                Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
            ));
        let inner = block.inner(dialog);
        frame.render_widget(block, dialog);
        if inner.height == 0 || inner.width < 2 {
            return;
        }

        let visible = inner.height.saturating_sub(2).max(1) as usize;
        if self.selected < self.offset {
            self.offset = self.selected;
        } else if self.selected >= self.offset + visible {
            self.offset = self.selected + 1 - visible;
        }
        for (line, (index, text)) in texts
            .iter()
            .enumerate()
            .skip(self.offset)
            .take(visible)
            .enumerate()
        {
            let rect = Rect::new(inner.x, inner.y + line as u16, inner.width, 1);
            let style = if index == self.selected {
                Style::new()
                    .fg(Color::Black)
                    .bg(ACCENT)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::new()
            };
            frame.render_widget(
                Paragraph::new(Line::from(format!(" {text}")).style(style)),
                rect,
            );
            self.row_rects.push((rect, index));
        }
        if inner.height >= 3 {
            let hint = Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1);
            frame.render_widget(
                Paragraph::new(Span::styled(
                    format!(" {HINT}"),
                    Style::new().fg(Color::DarkGray),
                )),
                hint,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn menu() -> Menu {
        Menu::new(
            "Sort by",
            vec![
                MenuRow::new("Name", Mark::Radio(true)),
                MenuRow::new("Date added", Mark::Radio(false)),
                MenuRow::new("Favorites only", Mark::Check(false)),
                MenuRow::new("Genre", Mark::Submenu),
            ],
        )
    }

    fn draw(menu: &mut Menu) -> String {
        let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
        terminal.draw(|f| menu.render(f, f.area())).unwrap();
        let buffer = terminal.backend().buffer();
        (0..20)
            .map(|y| (0..60).map(|x| buffer[(x, y)].symbol()).collect::<String>() + "\n")
            .collect()
    }

    #[test]
    fn keys_move_wrap_choose_and_close() {
        let mut m = menu();
        assert_eq!(m.handle_key(key(KeyCode::Down)), None);
        assert_eq!(m.selected(), 1);
        assert_eq!(
            m.handle_key(key(KeyCode::Enter)),
            Some(MenuOutcome::Chosen(1))
        );
        m.handle_key(key(KeyCode::Up));
        m.handle_key(key(KeyCode::Up));
        assert_eq!(m.selected(), 3, "wraps to the end");
        m.handle_key(key(KeyCode::Down));
        assert_eq!(m.selected(), 0, "and back to the start");
        assert_eq!(
            m.handle_key(key(KeyCode::Char(' '))),
            Some(MenuOutcome::Chosen(0))
        );
        assert_eq!(m.handle_key(key(KeyCode::Esc)), Some(MenuOutcome::Close));
    }

    #[test]
    fn renders_marks_and_clicks_rows() {
        let mut m = menu();
        let screen = draw(&mut m);
        for text in [
            "Sort by",
            "(●) Name",
            "( ) Date added",
            "[ ] Favorites only",
            "Genre ▸",
            "Esc: close",
        ] {
            assert!(screen.contains(text), "{text}\n{screen}");
        }
        let (rect, _) = m.row_rects[2];
        assert_eq!(m.click(rect.x + 3, rect.y), Some(MenuOutcome::Chosen(2)));
        assert_eq!(m.selected(), 2);
        let area = m.area.unwrap();
        assert_eq!(m.click(area.x, area.y), None, "the border does nothing");
        assert_eq!(m.click(0, 0), Some(MenuOutcome::Close), "outside closes");

        m.set_rows(vec![MenuRow::new("Only", Mark::Check(true))]);
        assert_eq!(m.selected(), 0);
        assert!(draw(&mut m).contains("[✓] Only"));
    }

    #[test]
    fn long_menus_scroll_to_the_selection() {
        let rows = (0..40).map(|i| MenuRow::new(format!("Genre {i}"), Mark::Radio(false)));
        let mut m = Menu::new("Genre", rows.collect()).with_selected(30);
        let screen = draw(&mut m);
        assert!(screen.contains("Genre 30"), "{screen}");
        assert!(!screen.contains("Genre 0 "), "{screen}");
    }
}
