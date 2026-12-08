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
}
