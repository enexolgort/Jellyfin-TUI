//! Images shown in the terminal (posters, covers, photos): a small cache of decoded
//! images ready to draw with the best protocol the terminal supports (kitty, sixel,
//! iTerm2, or colored half-blocks everywhere else).

use crate::api::images::MaxSize;
use image::DynamicImage;
use ratatui_image::picker::Picker;
use ratatui_image::protocol::StatefulProtocol;
use std::collections::{HashMap, VecDeque};

/// How big an image is fetched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImageSize {
    /// Next to the details text.
    Poster,
    /// The full-screen photo viewer.
    Full,
}

impl ImageSize {
    pub fn max(self) -> MaxSize {
        match self {
            ImageSize::Poster => MaxSize {
                width: 600,
                height: 900,
            },
            ImageSize::Full => MaxSize {
                width: 1920,
                height: 1080,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ImageKey {
    pub item_id: String,
    pub size: ImageSize,
}

pub enum ImageEntry {
    /// Requested; waiting a moment in case the selection moves on.
    Waiting,
    Loading,
    Ready(Box<StatefulProtocol>),
    Failed,
}

/// Decoded images kept in memory.
const CAPACITY: usize = 48;

pub struct Images {
    /// `None` when images are turned off.
    picker: Option<Picker>,
    entries: HashMap<ImageKey, ImageEntry>,
    /// Insertion order, oldest first, for eviction.
    order: VecDeque<ImageKey>,
}

impl Images {
    pub fn new(picker: Option<Picker>) -> Self {
        Self {
            picker,
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub fn enabled(&self) -> bool {
        self.picker.is_some()
    }

    pub fn get(&self, key: &ImageKey) -> Option<&ImageEntry> {
        self.entries.get(key)
    }

    pub fn get_mut(&mut self, key: &ImageKey) -> Option<&mut ImageEntry> {
        self.entries.get_mut(key)
    }

    pub fn set(&mut self, key: ImageKey, entry: ImageEntry) {
        if self.entries.insert(key.clone(), entry).is_none() {
            self.order.push_back(key);
            while self.order.len() > CAPACITY {
                if let Some(old) = self.order.pop_front() {
                    self.entries.remove(&old);
                }
            }
        }
    }

    pub fn remove(&mut self, key: &ImageKey) {
        self.entries.remove(key);
        self.order.retain(|k| k != key);
    }

    /// Store a decoded image, ready to draw.
    pub fn insert_image(&mut self, key: ImageKey, image: DynamicImage) {
        let entry = match &self.picker {
            Some(picker) => ImageEntry::Ready(Box::new(picker.new_resize_protocol(image))),
            None => ImageEntry::Failed,
        };
        self.set(key, entry);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(i: usize) -> ImageKey {
        ImageKey {
            item_id: format!("i{i}"),
            size: ImageSize::Poster,
        }
    }

    #[test]
    fn evicts_the_oldest_beyond_capacity() {
        let mut images = Images::new(Some(Picker::halfblocks()));
        for i in 0..CAPACITY + 2 {
            images.set(key(i), ImageEntry::Waiting);
        }
        assert!(images.get(&key(0)).is_none());
        assert!(images.get(&key(1)).is_none());
        assert!(images.get(&key(2)).is_some());
        assert!(images.get(&key(CAPACITY + 1)).is_some());
    }

    #[test]
    fn decoded_images_become_drawable() {
        let mut images = Images::new(Some(Picker::halfblocks()));
        images.insert_image(key(0), DynamicImage::new_rgb8(4, 4));
        assert!(matches!(images.get(&key(0)), Some(ImageEntry::Ready(_))));
        let mut off = Images::new(None);
        assert!(!off.enabled());
        off.insert_image(key(0), DynamicImage::new_rgb8(4, 4));
        assert!(matches!(off.get(&key(0)), Some(ImageEntry::Failed)));
    }
}
