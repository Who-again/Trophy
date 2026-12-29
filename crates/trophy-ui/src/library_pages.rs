use std::collections::HashMap;
use std::path::PathBuf;

use trophy_core::db::Database;
use trophy_core::models::{ClipQuery, ClipSummary, CompressionStatus};

pub const LIBRARY_PAGE_SIZE: usize = 25;
pub const MAX_CACHED_LIBRARY_PAGES: usize = 4;

#[derive(Debug, Clone, PartialEq)]
pub struct CachedClipCard {
    pub summary: ClipSummary,
    /// Verified on disk once when the page is loaded from SQLite to avoid per-frame `stat()`.
    pub valid_thumbnail_path: Option<PathBuf>,
}

#[derive(Debug, Clone)]
struct CachedPage {
    items: Vec<CachedClipCard>,
    last_used: u64,
}

/// Small bounded LRU cache of SQLite-paged `ClipSummary` rows for virtualized library scrolling.
pub struct LibraryPageCache {
    page_size: usize,
    max_pages: usize,
    tick: u64,
    pages: HashMap<usize, CachedPage>,
}

impl Default for LibraryPageCache {
    fn default() -> Self {
        Self::new(LIBRARY_PAGE_SIZE, MAX_CACHED_LIBRARY_PAGES)
    }
}

impl LibraryPageCache {
    pub fn new(page_size: usize, max_pages: usize) -> Self {
        Self {
            page_size: page_size.max(1),
            max_pages: max_pages.max(1),
            tick: 0,
            pages: HashMap::new(),
        }
    }

    pub fn cached_page_count(&self) -> usize {
        self.pages.len()
    }

    pub fn invalidate(&mut self) {
        self.pages.clear();
    }

    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    fn ensure_page_loaded(&mut self, db: &Database, query: &ClipQuery, page_index: usize) {
        if let Some(page) = self.pages.get_mut(&page_index) {
            self.tick = self.tick.wrapping_add(1);
            page.last_used = self.tick;
            return;
        }

        while self.pages.len() >= self.max_pages {
            let oldest = self
                .pages
                .iter()
                .min_by_key(|(_, page)| page.last_used)
                .map(|(&idx, _)| idx);
            let Some(oldest_idx) = oldest else {
                break;
            };
            self.pages.remove(&oldest_idx);
        }

        let offset = page_index.saturating_mul(self.page_size);
        let rows = db
            .list_clip_summaries_page(query, offset, self.page_size)
            .unwrap_or_default();
        let items = rows
            .into_iter()
            .map(|summary| {
                let valid_thumbnail_path = summary
                    .thumbnail_path
                    .as_deref()
                    .map(PathBuf::from)
                    .filter(|path| path.is_file());
                CachedClipCard {
                    summary,
                    valid_thumbnail_path,
                }
            })
            .collect();
        let last_used = self.next_tick();
        self.pages
            .insert(page_index, CachedPage { items, last_used });
    }

    /// Ensures all pages overlapping `[start, end)` are loaded and marks them recently used.
    pub fn ensure_range_loaded(
        &mut self,
        db: &Database,
        query: &ClipQuery,
        start: usize,
        end: usize,
    ) {
        if end <= start {
            return;
        }
        let first_page = start / self.page_size;
        let last_page = (end - 1) / self.page_size;
        for page_index in first_page..=last_page {
            self.ensure_page_loaded(db, query, page_index);
        }
    }

    /// Returns a borrowed reference to a cached item if its page is currently resident.
    pub fn get_loaded(&self, index: usize) -> Option<&CachedClipCard> {
        let page_index = index / self.page_size;
        let offset = index % self.page_size;
        self.pages
            .get(&page_index)
            .and_then(|page| page.items.get(offset))
    }

    pub fn get_range(
        &mut self,
        db: &Database,
        query: &ClipQuery,
        start: usize,
        end: usize,
    ) -> Vec<&CachedClipCard> {
        if end <= start {
            return Vec::new();
        }
        self.ensure_range_loaded(db, query, start, end);

        let mut out = Vec::with_capacity(end - start);
        for index in start..end {
            if let Some(item) = self.get_loaded(index) {
                out.push(item);
            }
        }
        out
    }

    pub fn update_saved_status(&mut self, clip_id: i64, saved: bool) {
        for page in self.pages.values_mut() {
            for card in &mut page.items {
                if card.summary.id == clip_id {
                    card.summary.is_saved = saved;
                }
            }
        }
    }

    pub fn update_compression_status(&mut self, clip_id: i64, status: CompressionStatus) {
        for page in self.pages.values_mut() {
            for card in &mut page.items {
                if card.summary.id == clip_id {
                    card.summary.compression_status = status;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trophy_core::models::NewClip;

    fn seed_db(count: usize) -> Database {
        let db = Database::open_in_memory().expect("in-memory db");
        for i in 0..count {
            let clip = NewClip {
                file_path: format!("/clips/{i}.mkv"),
                thumbnail_path: None,
                title: format!("Clip {i}"),
                game_name: "CS2".to_string(),
                window_title: None,
                description: String::new(),
                created_at: i as i64,
                duration_secs: 30.0,
                width: 1920,
                height: 1080,
                fps: 60.0,
                codec: "hevc".to_string(),
                audio_track_count: 2,
                size_bytes: 1_000_000,
                original_size_bytes: None,
                is_saved: false,
                compression_status: CompressionStatus::None,
                compression_error: None,
                trim_start_secs: None,
                trim_end_secs: None,
            };
            db.insert_clip(&clip).expect("insert clip");
        }
        db
    }

    #[test]
    fn page_cache_loads_cross_page_ranges_evicts_lru_and_updates_in_place() {
        let db = seed_db(12);
        let query = ClipQuery::default();
        let mut cache = LibraryPageCache::new(3, 2);

        // Cross-page range [2..5] loads pages 0 and 1.
        let slice = cache.get_range(&db, &query, 2, 5);
        assert_eq!(slice.len(), 3);
        // Newest first: created_at 11, 10, 9, 8, 7, ...
        assert_eq!(slice[0].summary.title, "Clip 9");
        assert_eq!(slice[1].summary.title, "Clip 8");
        assert_eq!(slice[2].summary.title, "Clip 7");
        let target_id = slice[0].summary.id;
        assert_eq!(cache.cached_page_count(), 2);

        // Update clip in place without invalidating.
        cache.update_saved_status(target_id, true);
        cache.update_compression_status(target_id, CompressionStatus::Compressing);
        let updated = cache.get_range(&db, &query, 2, 3);
        assert!(updated[0].summary.is_saved);
        assert_eq!(
            updated[0].summary.compression_status,
            CompressionStatus::Compressing
        );

        // Touch page 0 so page 1 is evicted when loading page 2.
        let _ = cache.get_range(&db, &query, 0, 1);
        let p2 = cache.get_range(&db, &query, 6, 9);
        assert_eq!(p2.len(), 3);
        assert_eq!(p2[0].summary.title, "Clip 5");
        assert_eq!(cache.cached_page_count(), 2);
        assert!(cache.pages.contains_key(&0));
        assert!(!cache.pages.contains_key(&1));
        assert!(cache.pages.contains_key(&2));

        // Empty or inverted range returns empty vec.
        assert!(cache.get_range(&db, &query, 5, 5).is_empty());
        assert!(cache.get_range(&db, &query, 6, 3).is_empty());

        cache.invalidate();
        assert_eq!(cache.cached_page_count(), 0);
    }
}
