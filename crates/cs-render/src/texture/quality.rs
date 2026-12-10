//! Texture quality per texture group (TEX-012, SET-021) and the re-preparation it decides
//! (ENG-066). Plain data: the cache applies these decisions to its slots.

use crate::settings::Quality;

/// A texture group (SET-021). Textures of every other kind belong to no group and use the
/// overall quality.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextureGroup {
    Characters,
    Objects,
    Terrain,
}

impl TextureGroup {
    pub const ALL: [Self; 3] = [Self::Characters, Self::Objects, Self::Terrain];

    const fn bit(group: Option<Self>) -> u8 {
        match group {
            None => 1,
            Some(Self::Characters) => 2,
            Some(Self::Objects) => 4,
            Some(Self::Terrain) => 8,
        }
    }
}

/// Each group's own quality; `None` is the setting `same`, which uses the overall quality.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TextureGroups {
    pub characters: Option<Quality>,
    pub objects: Option<Quality>,
    pub terrain: Option<Quality>,
}

impl TextureGroups {
    pub fn get(&self, group: TextureGroup) -> Option<Quality> {
        match group {
            TextureGroup::Characters => self.characters,
            TextureGroup::Objects => self.objects,
            TextureGroup::Terrain => self.terrain,
        }
    }
}

/// The groups (and "no group") that requested one texture.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct GroupSet(u8);

impl GroupSet {
    #[must_use]
    pub fn with(self, group: Option<TextureGroup>) -> Self {
        Self(self.0 | TextureGroup::bit(group))
    }

    pub fn contains(self, group: Option<TextureGroup>) -> bool {
        self.0 & TextureGroup::bit(group) != 0
    }
}

/// The player's texture quality: `video.texture_quality` and the three group settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextureQualities {
    pub overall: Quality,
    pub groups: TextureGroups,
}

impl TextureQualities {
    pub fn uniform(overall: Quality) -> Self {
        Self {
            overall,
            groups: TextureGroups::default(),
        }
    }

    /// One group's quality, or the overall quality for `same` and for textures in no group.
    pub fn of(&self, group: Option<TextureGroup>) -> Quality {
        group
            .and_then(|group| self.groups.get(group))
            .unwrap_or(self.overall)
    }

    /// SET-021: a texture several groups request uses the highest of their qualities.
    pub fn effective(&self, requests: GroupSet) -> Quality {
        let groups = std::iter::once(None).chain(TextureGroup::ALL.map(Some));
        groups
            .filter(|&group| requests.contains(group))
            .map(|group| self.of(group))
            .max()
            .unwrap_or(self.overall)
    }

    /// ENG-066: the quality a resident texture prepared at `prepared` and requested by
    /// `requests` must be prepared again at, or `None` when its effective quality is unchanged.
    pub fn reprepare(&self, prepared: Quality, requests: GroupSet) -> Option<Quality> {
        let effective = self.effective(requests);
        (effective != prepared).then_some(effective)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Quality::{High, Low, Medium};

    fn qualities(
        overall: Quality,
        characters: Option<Quality>,
        terrain: Option<Quality>,
    ) -> TextureQualities {
        TextureQualities {
            overall,
            groups: TextureGroups {
                characters,
                objects: None,
                terrain,
            },
        }
    }

    #[test]
    fn set_021_group_setting_or_overall_for_same_and_for_no_group() {
        let set = qualities(High, Some(Medium), None);
        let only = |group| GroupSet::default().with(group);
        assert_eq!(set.effective(only(Some(TextureGroup::Characters))), Medium);
        // `same` (None) and textures of other kinds (UI, effects, sky) use the overall quality.
        assert_eq!(set.effective(only(Some(TextureGroup::Terrain))), High);
        assert_eq!(set.effective(only(None)), High);
        assert_eq!(set.effective(GroupSet::default()), High);
    }

    #[test]
    fn set_021_a_texture_several_groups_request_uses_the_highest_quality() {
        let set = qualities(Low, Some(Medium), Some(High));
        let characters_and_terrain = GroupSet::default()
            .with(Some(TextureGroup::Characters))
            .with(Some(TextureGroup::Terrain));
        assert_eq!(set.effective(characters_and_terrain), High);
        let characters_and_ui = GroupSet::default()
            .with(Some(TextureGroup::Characters))
            .with(None);
        assert_eq!(set.effective(characters_and_ui), Medium);
        // Order of requests does not matter (MAP-025): the result never depends on which load came first.
        let terrain_then_characters = GroupSet::default()
            .with(Some(TextureGroup::Terrain))
            .with(Some(TextureGroup::Characters));
        assert_eq!(set.effective(terrain_then_characters), High);
    }

    #[test]
    fn eng_066_only_textures_whose_effective_quality_changed_are_prepared_again() {
        let before = qualities(High, Some(Medium), None);
        let after = qualities(High, Some(Low), None);
        let characters = GroupSet::default().with(Some(TextureGroup::Characters));
        let terrain = GroupSet::default().with(Some(TextureGroup::Terrain));
        let shared = characters.with(Some(TextureGroup::Terrain));
        let prepared = |requests| before.effective(requests);

        assert_eq!(after.reprepare(prepared(characters), characters), Some(Low));
        assert_eq!(after.reprepare(prepared(terrain), terrain), None);
        // A texture the terrain also requests stays at the terrain's higher quality.
        assert_eq!(after.reprepare(prepared(shared), shared), None);

        // The overall setting moves every texture that follows it, and none that does not.
        let lower = qualities(Medium, Some(Medium), None);
        assert_eq!(lower.reprepare(prepared(terrain), terrain), Some(Medium));
        assert_eq!(lower.reprepare(prepared(characters), characters), None);
        assert_eq!(lower.reprepare(prepared(shared), shared), Some(Medium));
    }

    #[cfg(feature = "gpu")]
    mod gpu {
        use std::sync::Arc;
        use std::time::Duration;

        use cs_formats::texture::{
            ColorSpace, Metadata, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape,
            WriteTexture, write,
        };

        use super::*;
        use crate::GpuDevice;
        use crate::resources::AssetId;
        use crate::texture::{
            LoadState, TextureAsset, TextureCache, TextureCacheConfig, TextureError, TextureHandle,
            TextureViewKind,
        };

        const TIMEOUT: Duration = Duration::from_secs(60);

        fn id(text: &str) -> AssetId {
            text.parse().unwrap()
        }

        /// A linear RGBA8 texture with its full mip chain and `lowq_skip` 2: high keeps 16×8,
        /// medium 8×4, low 4×2.
        fn mip_chain() -> Vec<u8> {
            let levels: Vec<Vec<u8>> = (0..5u32)
                .map(|mip| [9u8, 9, 9, 255].repeat(((16 >> mip).max(1) * (8 >> mip).max(1)) as usize))
                .collect();
            let slices: Vec<&[u8]> = levels.iter().map(Vec::as_slice).collect();
            write(&WriteTexture {
                info: TextureInfo {
                    width: 16,
                    height: 8,
                    shape: TextureShape::D2,
                    payload: Payload::Native(PixelFormat::Rgba8),
                    color_space: ColorSpace::Linear,
                    color_primaries: 1,
                    premultiplied_alpha: false,
                    metadata: Metadata {
                        lowq_skip: Some(2),
                        ..Metadata::default()
                    },
                },
                supercompression: Supercompression::None,
                levels: &slices,
                global_data: &[],
            })
            .unwrap()
        }

        fn cache(quality: Quality) -> TextureCache {
            let bytes = Arc::new(mip_chain());
            let config = TextureCacheConfig {
                quality,
                worker_threads: 1,
                ..TextureCacheConfig::default()
            };
            TextureCache::new(
                GpuDevice::headless().unwrap(),
                config,
                move |asset: &AssetId| match asset.as_str() {
                    "seq/walk.cstexseq" => Ok(
                        b"frames = [\"seq/a.ktx2\", \"seq/b.ktx2\"]\nframe_rate = 2\nloop_mode = \"loop\"\n"
                            .to_vec(),
                    ),
                    "seq/broken.cstexseq" => Ok(b"frames = 3".to_vec()),
                    "bad/corrupt.ktx2" => Ok(b"not a texture".to_vec()),
                    "bad/missing.ktx2" => Err("no such asset"),
                    _ => Ok(bytes.as_ref().clone()),
                },
            )
            .unwrap()
        }

        fn size(handle: &TextureHandle) -> (u32, u32) {
            assert_eq!(handle.state(), LoadState::Ready, "{}", handle.id());
            let info = handle.info().unwrap();
            let texture = handle.texture().unwrap();
            assert_eq!((texture.width(), texture.height()), (info.width, info.height));
            (info.width, info.height)
        }

        #[test]
        fn tex_012_set_021_the_cache_prepares_each_texture_at_its_groups_quality_and_again_on_change() {
            let gpu = GpuDevice::headless().unwrap();
            for (config, what) in [
                (
                    TextureCacheConfig {
                        upload_budget: 0,
                        ..TextureCacheConfig::default()
                    },
                    "upload_budget",
                ),
                (
                    TextureCacheConfig {
                        worker_threads: 0,
                        ..TextureCacheConfig::default()
                    },
                    "worker_threads",
                ),
                (
                    TextureCacheConfig {
                        max_in_flight: 0,
                        ..TextureCacheConfig::default()
                    },
                    "max_in_flight",
                ),
            ] {
                let error = TextureCache::new(gpu.clone(), config, |_: &AssetId| Err::<Vec<u8>, _>("unused"))
                    .unwrap_err();
                assert!(
                    matches!(error, TextureError::InvalidConfig(text) if text.contains(what)),
                    "{what}"
                );
            }

            let mut cache = cache(Quality::Medium);
            assert_eq!(cache.quality(), Quality::Medium);
            assert_eq!(cache.worker_count(), 0, "workers start with the first load");
            cache.start_recording();
            assert_eq!(cache.set_request_group(Some(TextureGroup::Characters)), None);
            let characters = cache.load(id("tex/characters.ktx2"));
            cache.set_request_group(Some(TextureGroup::Objects));
            let objects = cache.load(id("tex/objects.ktx2"));
            assert_eq!(cache.request_group(), Some(TextureGroup::Objects));
            cache.set_request_group(None);
            let plain = cache.load(id("tex/plain.ktx2"));
            let again = cache.load(id("tex/plain.ktx2"));
            assert!(plain.shares_resource(&again));
            assert!(cache.has_pending_work());
            assert!(cache.finish_pending(TIMEOUT).unwrap() > 0);
            assert!(!cache.has_pending_work());
            assert_eq!(cache.worker_count(), 1);
            assert_eq!(cache.upload_pending_bytes(), 0);
            assert!(cache.take_unbudgeted_bytes() > 0);
            assert_eq!(cache.take_unbudgeted_bytes(), 0);
            assert_eq!(cache.finish_recording().len(), 4);
            assert!(cache.finish_recording().is_empty());
            assert_eq!(cache.live_gpu_textures(), 3);
            let counts = cache.counts();
            assert_eq!((counts.loading, counts.ready, counts.failed), (0, 3, 0));

            // Every group follows the overall medium quality until a group has its own setting.
            assert_eq!(size(&characters), (8, 4));
            assert_eq!(size(&objects), (8, 4));
            assert_eq!(size(&plain), (8, 4));
            let qualities = TextureQualities {
                overall: Quality::Low,
                groups: TextureGroups {
                    characters: Some(Quality::High),
                    objects: None,
                    terrain: None,
                },
            };
            assert_eq!(cache.set_qualities(qualities), 3);
            assert_eq!(
                cache.set_qualities(qualities),
                0,
                "unchanged qualities queue nothing"
            );
            assert_eq!(cache.qualities(), qualities);
            assert_eq!(cache.config().quality, Quality::Low);
            // Each keeps its current version until the new one has uploaded.
            assert_eq!(size(&plain), (8, 4));
            cache.finish_pending(TIMEOUT).unwrap();
            assert_eq!(size(&characters), (16, 8));
            assert_eq!(size(&objects), (4, 2));
            assert_eq!(size(&plain), (4, 2));
            assert_eq!(cache.live_gpu_textures(), 3, "the old versions are freed");

            // A changed file is read again at the quality the texture has.
            assert!(cache.reload(&id("tex/objects.ktx2")));
            assert!(!cache.reload(&id("tex/unknown.ktx2")));
            cache.finish_pending(TIMEOUT).unwrap();
            assert_eq!(size(&objects), (4, 2));

            // A deleted file: the handles keep their texture, and the next request starts afresh.
            cache.forget(&id("tex/objects.ktx2"));
            assert!(!cache.is_cached(&id("tex/objects.ktx2")));
            assert_eq!(objects.state(), LoadState::Ready);
            let fresh = cache.load(id("tex/objects.ktx2"));
            assert!(!fresh.shares_resource(&objects));
            cache.finish_pending(TIMEOUT).unwrap();

            drop((characters, objects, plain, again, fresh));
            cache.prune();
            assert_eq!(cache.live_gpu_textures(), 0);
            assert!(!cache.is_cached(&id("tex/plain.ktx2")));
        }

        #[test]
        fn eng_056_tex_020_failed_loads_are_listed_and_sequences_share_their_frames() {
            let mut cache = cache(Quality::High);
            let corrupt = cache.load(id("bad/corrupt.ktx2"));
            let missing = cache.load_with_kind(id("bad/missing.ktx2"), TextureViewKind::Cube);
            let TextureAsset::Sequence(walk) = cache.load_asset(id("seq/walk.cstexseq")) else {
                panic!("a .cstexseq asset is a sequence");
            };
            let TextureAsset::Sequence(broken) = cache.load_asset(id("seq/broken.cstexseq")) else {
                panic!("a .cstexseq asset is a sequence");
            };
            let TextureAsset::Static(frame) = cache.load_asset(id("seq/a.ktx2")) else {
                panic!("a .ktx2 asset is a single texture");
            };
            // Placeholders stand in while loading.
            let _ = corrupt.view();
            let _ = missing.view();
            let _ = walk.view_at(0.0);
            cache.finish_pending(TIMEOUT).unwrap();

            assert_eq!(corrupt.state(), LoadState::Failed);
            assert_eq!(missing.state(), LoadState::Failed);
            assert!(corrupt.info().is_none() && corrupt.texture().is_none());
            // The failed ones keep drawing a stand-in.
            let _ = missing.view();
            assert_eq!(broken.state(), LoadState::Failed);
            assert_eq!(
                cache.failed_ids(),
                [
                    id("bad/corrupt.ktx2"),
                    id("bad/missing.ktx2"),
                    id("seq/broken.cstexseq")
                ]
            );
            let counts = cache.counts();
            assert_eq!((counts.ready, counts.failed), (2, 2));

            assert!(walk.is_ready());
            assert!(cache.is_sequence_cached(&id("seq/walk.cstexseq")));
            assert_eq!(walk.frame_rate(), Some(2.0));
            let frames = walk.frames().unwrap();
            assert_eq!(frames.len(), 2);
            // The sequence's first frame is the texture requested on its own.
            assert!(frames[0].shares_resource(&frame));
            assert!(walk.frame_at(0.75).unwrap().shares_resource(&frames[1]));
            let _ = walk.view_at(1.25);

            // A failed texture stays failed until it is released; a ready sequence reads its descriptor again.
            assert!(!cache.reload(&id("bad/corrupt.ktx2")));
            assert!(!cache.reload(&id("seq/broken.cstexseq")));
            assert!(cache.reload(&id("seq/walk.cstexseq")));
            cache.finish_pending(TIMEOUT).unwrap();
            assert!(walk.is_ready());
            let walk_again = cache.load_sequence(id("seq/walk.cstexseq"));
            assert!(walk_again.shares_resource(&walk));

            drop((corrupt, missing, walk, walk_again, broken, frame, frames));
            cache.prune();
            assert!(cache.failed_ids().is_empty());
            assert_eq!(cache.live_gpu_textures(), 0);
        }
    }
}
