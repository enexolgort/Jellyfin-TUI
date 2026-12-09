//! Mouse hit-testing and double-click detection, independent of what the targets are.
//!
//! Each render clears a [`HitMap`] and records the screen rectangle of every
//! clickable element; a click is then mapped to the element containing it.
//! Elements recorded later are drawn on top, so they win when rectangles overlap.

use ratatui::layout::{Position, Rect};
use std::time::{Duration, Instant};

/// Screen rectangles of clickable elements, in drawing order.
#[derive(Debug, Clone)]
pub struct HitMap<T> {
    regions: Vec<(Rect, T)>,
}

impl<T> Default for HitMap<T> {
    fn default() -> Self {
        Self {
            regions: Vec::new(),
        }
    }
}

impl<T: Copy> HitMap<T> {
    /// Forget all regions (call at the start of each render).
    pub fn clear(&mut self) {
        self.regions.clear();
    }

    /// Record a clickable element. Empty rectangles are ignored.
    pub fn push(&mut self, area: Rect, target: T) {
        if !area.is_empty() {
            self.regions.push((area, target));
        }
    }

    /// The topmost element containing the cell at `(column, row)`.
    pub fn at(&self, column: u16, row: u16) -> Option<T> {
        let position = Position::new(column, row);
        self.regions
            .iter()
            .rev()
            .find(|(area, _)| area.contains(position))
            .map(|(_, target)| *target)
    }

    /// The rectangle recorded for `target` (topmost if several), mainly for tests.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn rect_of(&self, target: T) -> Option<Rect>
    where
        T: PartialEq,
    {
        self.regions
            .iter()
            .rev()
            .find(|(_, t)| *t == target)
            .map(|(area, _)| *area)
    }
}

/// Default maximum delay between the two clicks of a double-click.
pub const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// Detects double-clicks: two clicks on the same target within `window`.
#[derive(Debug, Clone)]
pub struct ClickTracker<T> {
    window: Duration,
    last: Option<(Instant, T)>,
}

impl<T: Copy + PartialEq> ClickTracker<T> {
    pub fn new(window: Duration) -> Self {
        Self { window, last: None }
    }

    /// Register a click; returns true if it completes a double-click.
    /// A third quick click starts a new sequence instead of counting again.
    pub fn click(&mut self, target: T, now: Instant) -> bool {
        let double = matches!(
            self.last,
            Some((at, previous)) if previous == target
                && now.checked_duration_since(at).is_some_and(|d| d <= self.window)
        );
        self.last = if double { None } else { Some((now, target)) };
        double
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_map_finds_topmost_region() {
        let mut hits = HitMap::default();
        hits.push(Rect::new(0, 0, 20, 10), 'a');
        hits.push(Rect::new(2, 2, 5, 1), 'b');
        hits.push(Rect::new(50, 50, 0, 0), 'z'); // empty: ignored
        assert_eq!(hits.at(0, 0), Some('a'));
        assert_eq!(hits.at(2, 2), Some('b'));
        assert_eq!(hits.at(6, 2), Some('b'));
        assert_eq!(hits.at(7, 2), Some('a')); // right edge is exclusive
        assert_eq!(hits.at(20, 0), None);
        assert_eq!(hits.at(50, 50), None);
        assert_eq!(hits.rect_of('b'), Some(Rect::new(2, 2, 5, 1)));
        hits.clear();
        assert_eq!(hits.at(0, 0), None);
    }

    #[test]
    fn double_click_needs_same_target_within_window() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut clicks = ClickTracker::new(DOUBLE_CLICK);
        assert!(!clicks.click(1, t0));
        assert!(clicks.click(1, t0 + ms(300)));
        // a third click starts over
        assert!(!clicks.click(1, t0 + ms(400)));
        // different target
        assert!(!clicks.click(2, t0 + ms(500)));
        // too slow
        assert!(!clicks.click(2, t0 + ms(1000)));
        // exactly at the limit counts
        assert!(clicks.click(2, t0 + ms(1400)));
    }
}
