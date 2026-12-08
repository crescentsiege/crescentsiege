//! Front-end asset sets and load classes (ENG-067).

use std::{collections::BTreeMap, sync::Arc};

use cs_pack_core::AssetId;

use crate::loading::LoadingPhase;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadClass {
    Blocking(LoadingPhase),
    High,
    Normal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FrontSet {
    Session,
    FrontEnd,
    SelectScene,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrontNeed {
    Profile,
    Table,
    Strings,
    Font,
    Cursor,
    Layout,
    SelectScene,
    OpeningWindow,
    UiTexture,
}

impl FrontNeed {
    pub fn policy(self) -> (Option<FrontSet>, LoadClass) {
        use FrontNeed::*;
        use LoadingPhase::Start;

        match self {
            Profile | Table | Strings => (Some(FrontSet::Session), LoadClass::Blocking(Start)),
            Font | Cursor | Layout => (Some(FrontSet::FrontEnd), LoadClass::Blocking(Start)),
            SelectScene => (Some(FrontSet::SelectScene), LoadClass::Blocking(Start)),
            OpeningWindow => (None, LoadClass::High),
            UiTexture => (None, LoadClass::Normal),
        }
    }
}

/// Retains loaded assets for the lifetime of their front-end set. Shared consumers may keep
/// their handles when a set is released.
#[derive(Debug)]
pub struct FrontSets<T: ?Sized>(BTreeMap<FrontSet, BTreeMap<AssetId, Arc<T>>>);

impl<T: ?Sized> Default for FrontSets<T> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<T: ?Sized> FrontSets<T> {
    pub fn hold(&mut self, set: FrontSet, id: AssetId, asset: Arc<T>) {
        self.0.entry(set).or_default().insert(id, asset);
    }

    pub fn get(&self, set: FrontSet, id: &AssetId) -> Option<&Arc<T>> {
        self.0.get(&set)?.get(id)
    }

    pub fn release(&mut self, set: FrontSet) {
        self.0.remove(&set);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test] // ENG-067: the front end's loading needs, their classes and the sets that hold them.
    fn eng_067_front_needs_map_to_their_class_and_set_and_a_released_set_drops_only_its_hold() {
        use FrontNeed::*;
        let start = LoadClass::Blocking(LoadingPhase::Start);
        for (need, expected) in [
            (Profile, (Some(FrontSet::Session), start)),
            (Table, (Some(FrontSet::Session), start)),
            (Strings, (Some(FrontSet::Session), start)),
            (Font, (Some(FrontSet::FrontEnd), start)),
            (Cursor, (Some(FrontSet::FrontEnd), start)),
            (Layout, (Some(FrontSet::FrontEnd), start)),
            (SelectScene, (Some(FrontSet::SelectScene), start)),
            (OpeningWindow, (None, LoadClass::High)),
            (UiTexture, (None, LoadClass::Normal)),
        ] {
            assert_eq!(need.policy(), expected, "{need:?}");
        }

        let mut sets = FrontSets::<str>::default();
        let id: AssetId = "ui/login.cslayout".parse().unwrap();
        let shared: Arc<str> = Arc::from("layout");
        sets.hold(FrontSet::FrontEnd, id.clone(), shared.clone());
        sets.hold(FrontSet::SelectScene, id.clone(), shared.clone());
        assert_eq!(Arc::strong_count(&shared), 3);
        sets.release(FrontSet::SelectScene);
        assert!(sets.get(FrontSet::SelectScene, &id).is_none());
        assert_eq!(
            sets.get(FrontSet::FrontEnd, &id).map(|asset| &**asset),
            Some("layout")
        );
        assert_eq!(Arc::strong_count(&shared), 2);
        sets.release(FrontSet::FrontEnd);
        assert_eq!(Arc::strong_count(&shared), 1);
    }
}
