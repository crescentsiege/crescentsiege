use std::collections::BTreeSet;

use cs_formats::zone::{Area, AreaAction};
use cs_profile::{
    Profile,
    engine::zone::{AREA_NOTICE_COLOUR, AREA_STOP_EFFECT, DEFAULT_NOTICE_COLOUR},
};

/// All containing areas, including repeated codes, in file order (ZON-062).
pub fn area_codes(areas: &[Area], point: [f32; 2]) -> impl Iterator<Item = u16> + '_ {
    areas
        .iter()
        .filter(move |area| area.shape.contains(point))
        .map(|area| area.code)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AreaSettings {
    pub notice_colour: u32,
    pub chat_system_colour: u32,
    /// An effect table ID.
    pub stop_effect: Option<u32>,
}

impl AreaSettings {
    pub fn from_profile(profile: &Profile, chat_system_colour: u32) -> Self {
        Self {
            notice_colour: profile
                .int(AREA_NOTICE_COLOUR)
                .and_then(|v| u32::try_from(v).ok())
                .unwrap_or(DEFAULT_NOTICE_COLOUR),
            chat_system_colour,
            stop_effect: profile
                .int(AREA_STOP_EFFECT)
                .and_then(|v| u32::try_from(v).ok())
                .filter(|&v| v != 0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AreaEvent<'a> {
    Notice {
        text: &'a str,
        colour: u32,
        timing: [f32; 3],
    },
    Chat {
        text: &'a str,
        colour: u32,
    },
    StopEffect(u32),
}

#[derive(Debug, Default)]
pub struct AreaState {
    codes: BTreeSet<u16>,
    next_codes: BTreeSet<u16>,
}

impl AreaState {
    /// Emits an action followed by its effect stop. The caller resolves text IDs and applies
    /// stops to the player when the effect is playing.
    pub fn update<'a>(
        &mut self,
        areas: &'a [Area],
        point: [f32; 2],
        settings: AreaSettings,
        mut emit: impl FnMut(AreaEvent<'a>),
    ) {
        let mut containing = areas.iter().filter(|area| area.shape.contains(point));
        let firing = if let Some(first) = containing.next() {
            self.next_codes.insert(first.code);
            if let Some(second) = containing.next() {
                let mut fire = None;
                for area in [first, second].into_iter().chain(containing) {
                    self.next_codes.insert(area.code);
                    if fire.is_none() && !self.codes.contains(&area.code) {
                        fire = Some(area);
                    }
                }
                fire
            } else {
                (self.codes != self.next_codes).then_some(first)
            }
        } else {
            None
        };

        if let Some(area) = firing {
            let colour = |default| if area.colour == 0 { default } else { area.colour };
            match area.action {
                AreaAction::None => {}
                AreaAction::Notice => emit(AreaEvent::Notice {
                    text: &area.text,
                    colour: colour(settings.notice_colour),
                    timing: area.timing,
                }),
                AreaAction::Chat => emit(AreaEvent::Chat {
                    text: &area.text,
                    colour: colour(settings.chat_system_colour),
                }),
            }
        }
        let stop = self.next_codes.is_empty() || firing.is_some_and(|area| !area.keep_effect);
        if stop && let Some(effect) = settings.stop_effect {
            emit(AreaEvent::StopEffect(effect));
        }

        std::mem::swap(&mut self.codes, &mut self.next_codes);
        self.next_codes.clear();
    }
}
