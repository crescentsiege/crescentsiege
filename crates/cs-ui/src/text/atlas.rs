//! Bounded LRU glyph packing and draw-list updates (STR-023).

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt,
    sync::{Arc, Mutex, Once, PoisonError},
};

use etagere::{Allocation, AtlasAllocator, size2};

use crate::draw::{
    GlyphAtlasId, GlyphAtlasPage, GlyphAtlasSnapshot, GlyphAtlasStream, GlyphAtlasUpdate, UiDrawList,
};

use super::{
    TextError,
    raster::{Bitmap, GlyphKey},
};

/// Texture budget. Each page has one byte of coverage per texel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtlasConfig {
    pub page_size: [u32; 2],
    pub max_pages: u32,
}

impl Default for AtlasConfig {
    fn default() -> Self {
        Self {
            page_size: [1024, 1024],
            max_pages: 4,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Region {
    pub atlas: GlyphAtlasId,
    pub texel: [u32; 2],
    pub bearing: [i32; 2],
    pub size: [u32; 2],
}

struct Page {
    pixels: GlyphAtlasPage,
    allocator: AtlasAllocator,
}

impl Page {
    #[allow(
        clippy::indexing_slicing,
        reason = "the allocator fits the bitmap rectangle inside the page"
    )]
    fn write(&mut self, [x, y]: [u32; 2], bitmap: &Bitmap) {
        let width = bitmap.size[0] as usize;
        let stride = self.pixels.size[0] as usize;
        let start = y as usize * stride + x as usize;
        let coverage = Arc::make_mut(&mut self.pixels.coverage);
        for (row, source) in bitmap.coverage.chunks_exact(width).enumerate() {
            let offset = start + stride * row;
            coverage[offset..offset + width].copy_from_slice(source);
        }
    }
}

struct Entry {
    page: usize,
    allocation: etagere::AllocId,
    region: Option<Region>,
    stamp: u64,
}

pub(super) struct Atlas {
    config: AtlasConfig,
    pages: Vec<Page>,
    entries: HashMap<GlyphKey, Entry>,
    lru: BTreeMap<u64, GlyphKey>,
    pins: Vec<GlyphKey>,
    stamp: u64,
    next_id: u32,
    stream: Arc<Mutex<GlyphAtlasStream>>,
    version: u64,
    deferred: Vec<GlyphKey>,
    deferred_set: HashSet<GlyphKey>,
}

impl fmt::Debug for Atlas {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Atlas")
            .field("config", &self.config)
            .field("pages", &self.pages.len())
            .field("glyphs", &self.entries.len())
            .finish()
    }
}

impl Atlas {
    pub fn new(config: AtlasConfig) -> Result<Self, TextError> {
        if config.max_pages == 0 || config.page_size.iter().any(|size| !(4..=4096).contains(size)) {
            return Err(TextError::InvalidAtlasConfig);
        }
        Ok(Self {
            config,
            pages: Vec::new(),
            entries: HashMap::new(),
            lru: BTreeMap::new(),
            pins: Vec::new(),
            stamp: 0,
            next_id: 0,
            stream: Arc::default(),
            version: 0,
            deferred: Vec::new(),
            deferred_set: HashSet::new(),
        })
    }

    pub fn begin_frame(&mut self, clear: bool, list: &mut UiDrawList) -> Vec<GlyphKey> {
        let reset = {
            let stream = self.stream.lock().unwrap_or_else(PoisonError::into_inner);
            stream.reset
        };
        if reset || clear {
            if reset {
                self.stream = Arc::default();
                self.version = 0;
                self.pages.clear();
            } else {
                self.ensure_snapshot(list);
                let start = list.glyph_atlas_updates.len();
                list.glyph_atlas_updates
                    .extend(self.pages.drain(..).map(|page| GlyphAtlasUpdate::Remove {
                        atlas: page.pixels.atlas,
                    }));
                self.record_changes(list, start);
            }
            self.entries.clear();
            self.lru.clear();
            self.pins.clear();
            self.deferred.clear();
        } else {
            self.release_pins(0);
        }
        self.ensure_snapshot(list);
        self.deferred_set.clear();
        std::mem::take(&mut self.deferred)
    }

    pub fn defer(&mut self, key: GlyphKey) {
        static WARN: Once = Once::new();
        WARN.call_once(|| tracing::warn!("glyph atlas capacity exceeded; glyphs deferred to a later frame"));
        if self.deferred_set.insert(key) {
            self.deferred.push(key);
        }
    }

    pub fn ensure_snapshot(&self, list: &mut UiDrawList) {
        list.glyph_atlas_snapshot
            .get_or_insert_with(|| GlyphAtlasSnapshot {
                stream: Arc::clone(&self.stream),
                version: self.version,
                pages: self.pages.iter().map(|page| page.pixels.clone()).collect(),
            });
    }

    fn record_changes(&mut self, list: &mut UiDrawList, start: usize) {
        if let Some(updates) = list.glyph_atlas_updates.get(start..) {
            self.version += updates.len() as u64;
            self.stream
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .updates
                .extend(updates.iter().cloned());
        }
        if let Some(snapshot) = &mut list.glyph_atlas_snapshot {
            snapshot.version = self.version;
            snapshot.pages.clear();
            snapshot
                .pages
                .extend(self.pages.iter().map(|page| page.pixels.clone()));
        }
    }

    pub fn pin_count(&self) -> usize {
        self.pins.len()
    }

    pub fn release_pins(&mut self, from: usize) {
        for key in self.pins.drain(from..) {
            if let Some(entry) = self.entries.get(&key) {
                self.lru.insert(entry.stamp, key);
            }
        }
    }

    pub fn get_or_insert(
        &mut self,
        key: GlyphKey,
        list: &mut UiDrawList,
        make_bitmap: impl FnOnce([u32; 2]) -> Result<Option<Bitmap>, TextError>,
    ) -> Result<Option<Region>, TextError> {
        self.stamp = self.stamp.checked_add(1).ok_or(TextError::AtlasFull)?;
        if let Some(entry) = self.entries.get_mut(&key) {
            let was_evictable = self.lru.remove(&entry.stamp).is_some();
            entry.stamp = self.stamp;
            if entry.region.is_none() {
                self.lru.insert(entry.stamp, key);
            } else if was_evictable {
                self.pins.push(key);
            }
            return Ok(entry.region);
        }

        let bitmap = make_bitmap(self.config.page_size)?;
        // Reserve a texel for empty glyphs so their cache entries are bounded too.
        let [width, height] = bitmap.as_ref().map_or([1, 1], |bitmap| bitmap.size);
        let previous_updates = list.glyph_atlas_updates.len();
        let (index, allocation) =
            self.allocate(size2(width as i32, height as i32), &mut list.glyph_atlas_updates)?;
        let page = self.pages.get_mut(index).ok_or(TextError::AtlasFull)?;
        let origin = [
            allocation.rectangle.min.x as u32,
            allocation.rectangle.min.y as u32,
        ];
        let region = bitmap.map(|bitmap| {
            // Release this list's page handles so this write can reuse the backing buffer.
            // Earlier lists still hold their original pixels through copy-on-write.
            if let Some(snapshot) = &mut list.glyph_atlas_snapshot {
                snapshot.pages.clear();
            }
            page.write(origin, &bitmap);
            list.glyph_atlas_updates.push(GlyphAtlasUpdate::Upload {
                atlas: page.pixels.atlas,
                origin,
                size: bitmap.size,
                coverage: bitmap.coverage,
            });
            let [x, y] = origin;
            let [left, top] = bitmap.origin;
            Region {
                atlas: page.pixels.atlas,
                texel: [x + 1, y + 1],
                bearing: [left + 1, top + 1],
                size: [width - 2, height - 2],
            }
        });
        if list.glyph_atlas_updates.len() != previous_updates {
            self.record_changes(list, previous_updates);
        }
        self.entries.insert(
            key,
            Entry {
                page: index,
                allocation: allocation.id,
                region,
                stamp: self.stamp,
            },
        );
        if region.is_some() {
            self.pins.push(key);
        } else {
            self.lru.insert(self.stamp, key);
        }
        Ok(region)
    }

    fn allocate(
        &mut self,
        size: etagere::Size,
        updates: &mut Vec<GlyphAtlasUpdate>,
    ) -> Result<(usize, Allocation), TextError> {
        loop {
            if let Some(found) = self
                .pages
                .iter_mut()
                .enumerate()
                .find_map(|(i, page)| page.allocator.allocate(size).map(|allocation| (i, allocation)))
            {
                return Ok(found);
            }
            if self.pages.len() < self.config.max_pages as usize {
                let [width, height] = self.config.page_size;
                let mut allocator = AtlasAllocator::new(size2(width as i32, height as i32));
                let allocation = allocator.allocate(size).ok_or(TextError::AtlasFull)?;
                let id = GlyphAtlasId(self.next_id);
                self.next_id = self.next_id.checked_add(1).ok_or(TextError::AtlasFull)?;
                let index = self.pages.len();
                self.pages.push(Page {
                    pixels: GlyphAtlasPage {
                        atlas: id,
                        size: [width, height],
                        coverage: vec![0; (width * height) as usize].into(),
                    },
                    allocator,
                });
                updates.push(GlyphAtlasUpdate::Create {
                    atlas: id,
                    size: [width, height],
                });
                return Ok((index, allocation));
            }

            // Current-frame quads can still reference pinned glyphs. Only
            // evictable glyphs live in the LRU while the frame is being built.
            let (_, key) = self.lru.pop_first().ok_or(TextError::AtlasFull)?;
            let entry = self.entries.remove(&key).ok_or(TextError::AtlasFull)?;
            let page = self.pages.get_mut(entry.page).ok_or(TextError::AtlasFull)?;
            page.allocator.deallocate(entry.allocation);
        }
    }
}
