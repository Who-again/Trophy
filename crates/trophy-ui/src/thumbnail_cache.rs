use std::collections::HashMap;
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    hash, App, AppContext, Entity, ImageCache, ImageCacheError, ImageCacheItem, RenderImage,
    Resource, Window,
};

pub const DEFAULT_THUMBNAIL_CACHE_CAPACITY: usize = 60;

/// Pure LRU eviction tracker keyed by arbitrary hashable identifiers.
#[derive(Debug, Clone)]
pub struct LruEvictionIndex<K> {
    capacity: usize,
    tick: u64,
    last_used: HashMap<K, u64>,
}

impl<K: Eq + Hash + Clone> LruEvictionIndex<K> {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            tick: 0,
            last_used: HashMap::new(),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.last_used.len()
    }

    pub fn is_empty(&self) -> bool {
        self.last_used.is_empty()
    }

    pub fn contains(&self, key: &K) -> bool {
        self.last_used.contains_key(key)
    }

    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    /// Marks `key` as most-recently-used if present, returning `true` on hit.
    pub fn touch(&mut self, key: &K) -> bool {
        if !self.last_used.contains_key(key) {
            return false;
        }
        let now = self.next_tick();
        if let Some(slot) = self.last_used.get_mut(key) {
            *slot = now;
        }
        true
    }

    /// Inserts or touches `key`, returning any evicted least-recently-used keys.
    pub fn insert_and_evict_if_full(&mut self, key: K) -> Vec<K> {
        if self.touch(&key) {
            return Vec::new();
        }
        let mut evicted = Vec::new();
        while self.last_used.len() >= self.capacity {
            let oldest = self
                .last_used
                .iter()
                .min_by_key(|(_, used)| **used)
                .map(|(k, _)| k.clone());
            let Some(oldest_key) = oldest else {
                break;
            };
            self.last_used.remove(&oldest_key);
            evicted.push(oldest_key);
        }
        let now = self.next_tick();
        self.last_used.insert(key, now);
        evicted
    }

    pub fn remove(&mut self, key: &K) -> bool {
        self.last_used.remove(key).is_some()
    }

    pub fn clear(&mut self) {
        self.last_used.clear();
    }
}

/// Bounded LRU GPUI `ImageCache` that explicitly calls `cx.drop_image` on eviction,
/// clip removal, and clear so decoded thumbnails never accumulate unboundedly in RAM/VRAM.
pub struct LruThumbnailCache {
    index: LruEvictionIndex<u64>,
    entries: HashMap<u64, ImageCacheItem>,
}

impl LruThumbnailCache {
    pub fn new(capacity: usize, cx: &mut App) -> Entity<Self> {
        let entity = cx.new(|_cx| Self {
            index: LruEvictionIndex::new(capacity),
            entries: HashMap::new(),
        });
        cx.observe_release(&entity, |cache, cx| {
            cache.clear(None, cx);
        })
        .detach();
        entity
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn load(
        &mut self,
        source: &Resource,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        let key = hash(source);
        if self.index.touch(&key) {
            if let Some(item) = self.entries.get(&key) {
                return item.use_image(window);
            }
        }

        let evicted_keys = self.index.insert_and_evict_if_full(key);
        for old_key in evicted_keys {
            if let Some(item) = self.entries.remove(&old_key) {
                drop_cached_item(item, Some(window), cx);
            }
        }

        let item = ImageCacheItem::new(source, cx);
        let result = item.use_image(window);
        self.entries.insert(key, item);
        result
    }

    pub fn remove_path(&mut self, path: &Path, window: Option<&mut Window>, cx: &mut App) {
        let path_buf: PathBuf = path.to_path_buf();
        let resource = Resource::Path(Arc::from(path_buf));
        let key = hash(&resource);
        self.index.remove(&key);
        if let Some(item) = self.entries.remove(&key) {
            drop_cached_item(item, window, cx);
        }
    }

    pub fn clear(&mut self, window: Option<&mut Window>, cx: &mut App) {
        self.index.clear();
        let entries = std::mem::take(&mut self.entries);
        match window {
            Some(win) => {
                for (_, item) in entries {
                    drop_cached_item(item, Some(win), cx);
                }
            }
            None => {
                for (_, item) in entries {
                    drop_cached_item(item, None, cx);
                }
            }
        }
    }
}

fn drop_cached_item(item: ImageCacheItem, window: Option<&mut Window>, cx: &mut App) {
    if let Some(Ok(image)) = item.get() {
        cx.drop_image(image, window);
    }
}

impl ImageCache for LruThumbnailCache {
    fn load(
        &mut self,
        resource: &Resource,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        LruThumbnailCache::load(self, resource, window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lru_eviction_index_respects_capacity_and_touch_order() {
        let mut lru = LruEvictionIndex::new(3);
        assert_eq!(lru.capacity(), 3);
        assert!(lru.is_empty());

        assert!(lru.insert_and_evict_if_full(1).is_empty());
        assert!(lru.insert_and_evict_if_full(2).is_empty());
        assert!(lru.insert_and_evict_if_full(3).is_empty());
        assert_eq!(lru.len(), 3);

        // Touch 1 so 2 becomes the least recently used.
        assert!(lru.touch(&1));
        assert!(!lru.touch(&99));

        assert_eq!(lru.insert_and_evict_if_full(4), vec![2]);
        assert!(lru.contains(&1));
        assert!(!lru.contains(&2));
        assert!(lru.contains(&3));
        assert!(lru.contains(&4));

        // Re-inserting an existing key refreshes it without evicting.
        assert!(lru.insert_and_evict_if_full(3).is_empty());
        assert_eq!(lru.insert_and_evict_if_full(5), vec![1]);
        assert!(!lru.contains(&1));
        assert!(lru.contains(&3));
        assert!(lru.contains(&4));
        assert!(lru.contains(&5));

        assert!(lru.remove(&4));
        assert!(!lru.remove(&4));
        assert_eq!(lru.len(), 2);

        lru.clear();
        assert!(lru.is_empty());
    }
}
