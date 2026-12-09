//! Asset sets and load classes (ENG-063, ENG-067).
//!
//! The client's long-lived requests are held by its sets: the session and front-end sets ([`FrontSets`]), the world
//! set ([`WorldSet`]) and the zone sets ([`ZoneSets`]). Dropping a set drops its handles; what no one else holds is
//! then released by the host (ENG-075 step 3, ENG-076).

use std::{collections::BTreeMap, sync::Arc};

use cs_pack_core::AssetId;

use crate::{
    assets::Assets,
    loading::LoadingPhase,
    scene::{EffectPreload, entities::EntityPlaceholder},
};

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
            // ENG-063: fonts and cursors are the session set's, from start-up to quit; the front-end windows'
            // layouts are the front-end set's.
            Profile | Table | Strings | Font | Cursor => {
                (Some(FrontSet::Session), LoadClass::Blocking(Start))
            }
            Layout => (Some(FrontSet::FrontEnd), LoadClass::Blocking(Start)),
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

/// The world set (ENG-063): what the client holds from entering the world until leaving it, by returning to character
/// select, logging out, losing the connection or quitting. It holds FXR-100's preloaded effects, loaded on the first
/// loading screen after entering the world (ENG-067, phase `effects`), and ENT-023's entity placeholder, loaded at the
/// first zone entry. Dropping it drops both, and ENG-076's release then frees what only it held.
#[derive(Debug, Default)]
pub struct WorldSet {
    effects: Option<EffectPreload>,
    placeholder: Placeholder,
}

#[derive(Debug, Default)]
enum Placeholder {
    /// Not read yet: the world has not entered a zone.
    #[default]
    Unread,
    /// Read at the first zone entry; `None` when the profile draws none or it could not load.
    Read(Option<Box<EntityPlaceholder>>),
}

impl WorldSet {
    /// The preloaded effects, once the preload has started.
    pub fn effects(&self) -> Option<&EffectPreload> {
        self.effects.as_ref()
    }

    pub fn effects_mut(&mut self) -> Option<&mut EffectPreload> {
        self.effects.as_mut()
    }

    /// Holds the effect preload started on the first loading screen after entering the world (FXR-100).
    pub fn hold_effects(&mut self, preload: EffectPreload) {
        self.effects = Some(preload);
    }

    /// ENT-023's placeholder, read and built the first time a zone of this world is entered (ENG-067: `blocking` at
    /// zone entry) and kept by the set after that; `None` when the profile draws none or it could not load.
    pub fn placeholder(&mut self, assets: &mut Assets) -> Option<&EntityPlaceholder> {
        if matches!(self.placeholder, Placeholder::Unread) {
            self.placeholder = Placeholder::Read(EntityPlaceholder::load(assets).map(Box::new));
        }
        match &self.placeholder {
            Placeholder::Read(placeholder) => placeholder.as_deref(),
            Placeholder::Unread => None,
        }
    }

    /// The placeholder the set holds, without reading it.
    pub fn held_placeholder(&self) -> Option<&EntityPlaceholder> {
        match &self.placeholder {
            Placeholder::Read(placeholder) => placeholder.as_deref(),
            Placeholder::Unread => None,
        }
    }

    /// Whether the set holds nothing: the world has not been entered, or has been left.
    pub fn is_empty(&self) -> bool {
        self.effects.is_none() && matches!(self.placeholder, Placeholder::Unread)
    }
}

/// The zone sets (ENG-063, ENG-075). Each is held by what the host keeps for its zone, `T` (the world scene, which
/// owns the handles zone entry requested), rather than by a copy of those handles: the entered zone's set while the
/// zone is entered, and, during a zone change, the old zone's until the next zone's set has been requested.
///
/// ENG-075 step 3's order is this type's: [`Self::set_aside`] keeps the old set when the change starts;
/// [`Self::enter`] takes the next zone's set, already requested, and only then drops the old one, so that what both
/// zones use is referenced throughout and is not loaded again. The host releases what no one holds after
/// [`Self::enter`] returns.
#[derive(Debug)]
pub struct ZoneSets<T> {
    entered: Option<T>,
    leaving: Option<T>,
}

impl<T> Default for ZoneSets<T> {
    fn default() -> Self {
        Self {
            entered: None,
            leaving: None,
        }
    }
}

impl<T> ZoneSets<T> {
    /// The entered zone's set.
    pub fn entered(&self) -> Option<&T> {
        self.entered.as_ref()
    }

    pub fn entered_mut(&mut self) -> Option<&mut T> {
        self.entered.as_mut()
    }

    /// The old zone's set during a zone change, held until the next zone's set is requested.
    pub fn leaving(&self) -> Option<&T> {
        self.leaving.as_ref()
    }

    /// A zone change starts: the entered zone's set is kept aside, not drawn, until [`Self::enter`]. Returns it so the
    /// host can stop what it plays.
    pub fn set_aside(&mut self) -> Option<&mut T> {
        let entered = self.entered.take()?;
        Some(self.leaving.insert(entered))
    }

    /// The next zone's set has been requested: it becomes the entered set, then the old zone's set is dropped
    /// (ENG-075 step 3). `None` when the host has no zone to enter, which drops the old set all the same.
    pub fn enter(&mut self, set: Option<T>) -> Option<&mut T> {
        self.entered = set;
        self.leaving = None;
        self.entered.as_mut()
    }

    /// Takes the entered zone's set out, keeping no old one (leaving the world, ENG-076).
    pub fn take_entered(&mut self) -> Option<T> {
        self.entered.take()
    }

    /// Leaving the world drops every zone set (ENG-076).
    pub fn leave(&mut self) {
        self.entered = None;
        self.leaving = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test] // ENG-063, ENG-067: the front end's loading needs, their classes and the sets that hold them.
    fn eng_067_front_needs_map_to_their_class_and_set_and_a_released_set_drops_only_its_hold() {
        use FrontNeed::*;
        let start = LoadClass::Blocking(LoadingPhase::Start);
        for (need, expected) in [
            (Profile, (Some(FrontSet::Session), start)),
            (Table, (Some(FrontSet::Session), start)),
            (Strings, (Some(FrontSet::Session), start)),
            (Font, (Some(FrontSet::Session), start)),
            (Cursor, (Some(FrontSet::Session), start)),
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

    #[test] // ENG-063, ENG-075 step 3: a zone change keeps the old zone set aside until the next one is entered.
    fn eng_063_075_the_old_zone_set_lets_go_only_once_the_next_one_is_entered() {
        let shared: Arc<str> = Arc::from("terrain");
        let own: Arc<str> = Arc::from("old zone's own");
        let mut zones = ZoneSets::default();
        assert!(zones.enter(Some(vec![shared.clone(), own.clone()])).is_some());
        assert_eq!((Arc::strong_count(&shared), Arc::strong_count(&own)), (2, 2));

        assert!(zones.set_aside().is_some());
        assert!(zones.entered().is_none(), "the old zone set is not drawn");
        assert!(zones.leaving().is_some());
        assert_eq!(
            (Arc::strong_count(&shared), Arc::strong_count(&own)),
            (2, 2),
            "the old zone set holds its assets during the change"
        );

        // The next zone's set is requested, taking what both zones use, before the old one lets go.
        let next = vec![shared.clone()];
        assert_eq!(Arc::strong_count(&shared), 3);
        zones.enter(Some(next));
        assert!(zones.leaving().is_none(), "the old zone set is dropped");
        assert_eq!(
            (Arc::strong_count(&shared), Arc::strong_count(&own)),
            (2, 1),
            "the shared asset stays held; the old zone's own is let go"
        );

        zones.leave();
        assert!(zones.entered().is_none() && zones.leaving().is_none());
        assert_eq!(
            Arc::strong_count(&shared),
            1,
            "leaving the world drops every zone set"
        );
        assert!(WorldSet::default().is_empty());
    }
}
