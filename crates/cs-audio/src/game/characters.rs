//! Character slots, animation sounds and strike sounds (AUD-030 to AUD-032, ITM-083).

use std::{collections::HashMap, io};

use cs_formats::{
    character::EventKind,
    table::{RowRef, Value},
};

use crate::mixer::{Group, Mixer, Play, VoiceId, VoiceTarget};

use super::events::SoundPlayback;

/// ENG-100's stream for death and guarded-strike choices.
pub const AUDIO_STREAM: u64 = (1 << 63) + 1;

/// Sound columns of the current looks row. Zero denotes an unbound sound.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LooksSounds {
    pub movement: u32,
    pub struck: u32,
    pub breathe: u32,
    pub attack: u32,
    pub death: [u32; 2],
}

impl From<RowRef<'_>> for LooksSounds {
    fn from(row: RowRef<'_>) -> Self {
        let id = |name| match row.get(name) {
            Some(Value::UInt(id)) => u32::try_from(id).unwrap_or_default(),
            _ => 0,
        };
        Self {
            movement: id("sound_move"),
            struck: id("sound_struck"),
            breathe: id("sound_breathe"),
            attack: id("sound_attack"),
            death: [id("sound_death_a"), id("sound_death_b")],
        }
    }
}

/// Combined item sound columns for an equipped hand item (ITM-027, ITM-083).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct HandSounds {
    pub swing: u32,
    pub struck: u32,
    /// True when the combined item's category is `shield`.
    pub shield: bool,
}

/// Sound inputs from the equipped items. Use the slot table's hand roles and `armour_sound`
/// tags. An empty slot or a null sound column supplies zero.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct EquipmentSounds {
    pub right: HandSounds,
    pub left: HandSounds,
    pub upper_struck: u32,
    pub lower_struck: u32,
}

/// The reusable positional slots of one character, plus its two one-shot death choices.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SoundSlots {
    pub movement: u32,
    pub struck: u32,
    pub breathe: u32,
    pub blow: u32,
    pub attack: u32,
    pub upper_armour: u32,
    pub lower_armour: u32,
    pub shield: u32,
    pub death: [u32; 2],
}

impl SoundSlots {
    /// Use the current looks row, combined equipment and the profile's `audio.blow_sound`.
    pub fn resolve(looks: LooksSounds, equipment: EquipmentSounds, blow: u32) -> Self {
        let mut slots = Self {
            movement: looks.movement,
            struck: looks.struck,
            breathe: looks.breathe,
            blow,
            death: looks.death,
            ..Self::default()
        };
        slots.refill_equipment(looks.attack, equipment);
        slots
    }

    /// Refresh the slots affected by an equipment change, using the looks row's attack fallback.
    pub fn refill_equipment(&mut self, looks_attack: u32, equipment: EquipmentSounds) {
        self.attack = [equipment.right.swing, equipment.left.swing, looks_attack]
            .into_iter()
            .find(|&id| id != 0)
            .unwrap_or_default();
        self.upper_armour = equipment.upper_struck;
        self.lower_armour = equipment.lower_struck;
        self.shield = if equipment.left.shield {
            equipment.left.struck
        } else {
            0
        };
    }

    fn get(self, slot: Slot) -> u32 {
        match slot {
            Slot::Move => self.movement,
            Slot::Struck => self.struck,
            Slot::Breathe => self.breathe,
            Slot::Blow => self.blow,
            Slot::Attack => self.attack,
            Slot::Upper => self.upper_armour,
            Slot::Lower => self.lower_armour,
            Slot::Shield => self.shield,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Slot {
    Move,
    Struck,
    Breathe,
    Blow,
    Attack,
    Upper,
    Lower,
    Shield,
}

impl Slot {
    const ALL: [Self; 8] = [
        Self::Move,
        Self::Struck,
        Self::Breathe,
        Self::Blow,
        Self::Attack,
        Self::Upper,
        Self::Lower,
        Self::Shield,
    ];

    fn target(self, character: u64) -> VoiceTarget {
        VoiceTarget::Character {
            character,
            slot: self as u8,
        }
    }
}

/// The character whose active animation generated the event, or whose strike is being resolved.
#[derive(Debug, Clone, Copy)]
pub struct CharacterSound<'a> {
    pub id: u64,
    /// Displayed world position in metres.
    pub position: [f32; 3],
    pub slots: &'a SoundSlots,
}

impl CharacterSound<'_> {
    fn play(self, slot: Slot, slots: SoundSlots) -> Play {
        let mut play = Play::new(slots.get(slot), slot.target(self.id), Group::Effects);
        play.position = Some(self.position);
        play
    }
}

/// State of the controller that generated the animation event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundAction {
    Attack,
    Dying,
    Idle,
    Moving,
    Other,
}

impl SoundAction {
    /// Select the audio behaviour for an ANI-040 action name.
    pub fn from_action(action: &str) -> Self {
        match action {
            "attack" => Self::Attack,
            "die" => Self::Dying,
            "idle" | "stance_idle" => Self::Idle,
            "walk" | "run" | "walk_back" => Self::Moving,
            _ => Self::Other,
        }
    }
}

/// The distances at which another character gains and loses its reusable sound slots.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlotRanges {
    pub fill: f32,
    pub empty: f32,
}

impl Default for SlotRanges {
    fn default() -> Self {
        Self {
            fill: 16.0,
            empty: 32.0,
        }
    }
}

/// A strike at the resolved hit moment. Call this only for a landed strike.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Strike {
    pub attacker_is_player: bool,
    pub target_alive: bool,
    pub guarded: bool,
}

/// The session's character sound state. Keep it across zone changes so draws retain their order.
#[derive(Debug)]
pub struct CharacterSounds {
    random: AudioRandom,
    blow_offset: f64,
    ranges: SlotRanges,
    filled: HashMap<u64, SoundSlots>,
}

impl CharacterSounds {
    /// `seed` is the resolved ENG-100 presentation seed. `blow_offset` is `audio.blow_offset`.
    pub fn new(seed: u64, blow_offset: f32, ranges: SlotRanges) -> io::Result<Self> {
        if !blow_offset.is_finite() || blow_offset < 0.0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid audio blow offset",
            ));
        }
        if !ranges.fill.is_finite()
            || !ranges.empty.is_finite()
            || ranges.fill < 0.0
            || ranges.empty < ranges.fill
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "audio.slot_empty_range must be finite and at least audio.slot_fill_range (nonnegative)",
            ));
        }
        Ok(Self {
            random: AudioRandom::new(seed),
            blow_offset: f64::from(blow_offset),
            ranges,
            filled: HashMap::new(),
        })
    }

    /// Update each character after setting the player's listener, before dispatching events this frame.
    /// Supply the current looks and equipment bindings. Mark corpses as nonliving even if they are still displayed.
    pub fn update_slots(
        &mut self,
        mixer: &mut Mixer,
        character: CharacterSound<'_>,
        is_player: bool,
        alive: bool,
    ) {
        let [x, y, z] = character.position.map(f64::from);
        let [px, py, pz] = mixer.listener().feet.map(f64::from);
        let distance = (x - px).hypot(y - py).hypot(z - pz);
        let filled = self.filled.contains_key(&character.id);
        let in_range =
            distance < f64::from(self.ranges.fill) || (filled && distance <= f64::from(self.ranges.empty));
        if alive && (is_player || in_range) {
            if let Some(previous) = self.filled.insert(character.id, *character.slots) {
                for slot in Slot::ALL {
                    if previous.get(slot) != character.slots.get(slot) {
                        mixer.release_slot(slot.target(character.id));
                    }
                }
            }
        } else {
            self.remove_character(mixer, character.id);
        }
    }

    /// Feed each fired animation event in order, with the action of the emitting controller.
    /// Walking, running and walking back use `Moving`. Stance idle uses `Idle`.
    pub fn animation_event(
        &mut self,
        playback: &mut SoundPlayback<'_>,
        character: CharacterSound<'_>,
        action: SoundAction,
        event: EventKind,
    ) -> io::Result<Option<VoiceId>> {
        use EventKind::{Sound0, Sound1};
        let slot = match (action, event) {
            (SoundAction::Attack, Sound0 | Sound1) => Slot::Attack,
            (SoundAction::Idle, Sound0) => Slot::Breathe,
            (SoundAction::Moving, Sound0 | Sound1) => Slot::Move,
            (SoundAction::Dying, Sound0) => {
                let [first, second] = character.slots.death;
                let sound_id = if self.random.integer(2) == 0 {
                    first
                } else {
                    second
                };
                let mut play = Play::new(sound_id, VoiceTarget::OneShot, Group::Effects);
                play.position = Some(character.position);
                return playback.clip(play);
            }
            _ => return Ok(None),
        };
        match self.filled.get(&character.id) {
            Some(&slots) => playback.clip(character.play(slot, slots)),
            None => Ok(None),
        }
    }

    /// Trigger the blow and the target's response in order. A nonliving target consumes no draw.
    pub fn strike(
        &mut self,
        playback: &mut SoundPlayback<'_>,
        attacker: CharacterSound<'_>,
        target: CharacterSound<'_>,
        strike: Strike,
    ) -> io::Result<()> {
        if !strike.target_alive {
            return Ok(());
        }
        let Some(&slots) = self.filled.get(&target.id) else {
            return Ok(());
        };
        let blow_result = playback.clip(self.blow(attacker, target, slots, strike.attacker_is_player));

        let response = if strike.guarded {
            self.armour(&slots)
        } else {
            Slot::Struck
        };
        let response_result = playback.clip(target.play(response, slots));
        blow_result.and(response_result).map(|_| ())
    }

    /// Trigger only the target's blow slot for a killing strike (AUD-032).
    pub fn strike_blow(
        &self,
        playback: &mut SoundPlayback<'_>,
        attacker: CharacterSound<'_>,
        target: CharacterSound<'_>,
        attacker_is_player: bool,
    ) -> io::Result<()> {
        let Some(&slots) = self.filled.get(&target.id) else {
            return Ok(());
        };
        playback.clip(self.blow(attacker, target, slots, attacker_is_player))?;
        Ok(())
    }

    /// Stop and discard the character's slots when it leaves the world. One-shots keep playing.
    pub fn remove_character(&mut self, mixer: &mut Mixer, character: u64) {
        if self.filled.remove(&character).is_some() {
            for slot in Slot::ALL {
                mixer.release_slot(slot.target(character));
            }
        }
    }

    fn armour(&mut self, slots: &SoundSlots) -> Slot {
        let order = if self.random.integer(3) < 2 {
            [Slot::Upper, Slot::Lower, Slot::Shield]
        } else {
            [Slot::Lower, Slot::Shield, Slot::Upper]
        };
        order
            .into_iter()
            .find(|&slot| slots.get(slot) != 0)
            .unwrap_or(Slot::Struck)
    }

    fn blow(
        &self,
        attacker: CharacterSound<'_>,
        target: CharacterSound<'_>,
        slots: SoundSlots,
        attacker_is_player: bool,
    ) -> Play {
        let mut blow = target.play(Slot::Blow, slots);
        blow.position = Some(self.blow_position(attacker.position, target.position, attacker_is_player));
        blow
    }

    fn blow_position(&self, attacker: [f32; 3], target: [f32; 3], player: bool) -> [f32; 3] {
        let [ax, ay, az] = attacker.map(f64::from);
        let [tx, ty, tz] = target.map(f64::from);
        let (x, y, z) = (ax - tx, ay - ty, az - tz);
        let distance = x.hypot(y).hypot(z);
        if !distance.is_finite() || distance == 0.0 || (player && distance < self.blow_offset) {
            return attacker;
        }
        let offset = self.blow_offset / distance;
        [tx + x * offset, ty + y * offset, tz + z * offset].map(|value| value as f32)
    }
}

/// FXR-004's PCG32, seeded with the audio stream. The world runtime uses the same algorithm for
/// its own streams. This local state lets the audio worker own its draws independently.
#[derive(Debug)]
struct AudioRandom(u64);

impl AudioRandom {
    const INCREMENT: u64 = (AUDIO_STREAM << 1) | 1;

    fn new(seed: u64) -> Self {
        let mut random = Self(Self::INCREMENT.wrapping_add(seed));
        random.next();
        random
    }

    fn next(&mut self) -> u32 {
        let old = self.0;
        self.0 = old
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(Self::INCREMENT);
        let bits = (((old >> 18) ^ old) >> 27) as u32;
        bits.rotate_right((old >> 59) as u32)
    }

    fn integer(&mut self, count: u32) -> u32 {
        ((u64::from(self.next()) * u64::from(count)) >> 32) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        VoiceKind,
        game::{
            events::tests::{Assets, mixer, render, sound_table},
            log::SoundProbe,
        },
        listener::{Attenuation, Listener},
        mixer::SAMPLE_RATE,
    };

    #[test]
    fn t_aud_04_scripted_fight() {
        let table = sound_table(&[
            (11, "move", 0),
            (12, "struck", 0),
            (13, "breathe", 0),
            (14, "blow", 0),
            (15, "swing", 0),
            (16, "upper", 0),
            (17, "lower", 0),
            (18, "shield", 0),
            (19, "death_a", 0),
            (20, "death_b", 0),
        ]);
        let looks = LooksSounds {
            movement: 11,
            struck: 12,
            breathe: 13,
            attack: 21,
            death: [19, 20],
        };
        let right = HandSounds {
            swing: 15,
            ..Default::default()
        };
        let left = HandSounds {
            swing: 22,
            struck: 18,
            shield: true,
        };
        let equipment = EquipmentSounds {
            right,
            left,
            upper_struck: 16,
            lower_struck: 17,
        };
        let mut slots = SoundSlots::resolve(looks, equipment, 14);
        assert_eq!(slots.attack, 15);
        slots.refill_equipment(
            looks.attack,
            EquipmentSounds {
                right: HandSounds::default(),
                ..equipment
            },
        );
        assert_eq!(slots.attack, 22);
        slots.refill_equipment(looks.attack, EquipmentSounds::default());
        assert_eq!(
            (slots.attack, slots.upper_armour, slots.lower_armour, slots.shield),
            (21, 0, 0, 0)
        );
        slots.refill_equipment(
            looks.attack,
            EquipmentSounds {
                left: HandSounds {
                    shield: false,
                    ..left
                },
                ..equipment
            },
        );
        assert_eq!(slots.shield, 0);
        slots.refill_equipment(looks.attack, equipment);

        let mut audio = CharacterSounds::new(42, 6.0, SlotRanges::default()).unwrap();
        let mut mixer = mixer();
        let mut assets = Assets;
        render::<8>(&mut mixer);
        let mut probe = SoundProbe::new(mixer.frame());
        let listener = Listener::default();
        let curve = Attenuation::default();
        let start = [0.0; 3];
        let end = [4.0, 0.0, 0.0];
        let attacker_slots = SoundSlots { blow: 0, ..slots };
        let attacker = CharacterSound {
            id: 101,
            position: start,
            slots: &attacker_slots,
        };
        let target = CharacterSound {
            id: 102,
            position: end,
            slots: &slots,
        };
        audio.update_slots(&mut mixer, attacker, true, true);
        audio.update_slots(&mut mixer, target, false, true);
        let centre = 0.25 * std::f32::consts::FRAC_1_SQRT_2;
        use EventKind::{Hit0, Sound0, Sound1};
        use SoundAction::{Attack, Dying, Idle, Moving};

        for (action, event, actor, first_frame) in [
            (Idle, Sound1, attacker, [0.0; 2]),
            (Idle, Sound0, attacker, [centre; 2]),
            (Moving, Sound0, target, [0.0625, 0.0]),
            (Moving, Sound1, target, [0.0625, 0.0]),
            (Attack, Sound0, attacker, [centre; 2]),
            (Attack, Sound1, attacker, [centre; 2]),
            (Attack, Hit0, attacker, [0.0; 2]),
        ] {
            let mut playback =
                SoundPlayback::new(&mut mixer, &table, &mut assets).with_probe(&mut probe, listener, curve);
            audio
                .animation_event(&mut playback, actor, action, event)
                .unwrap();
            close(render::<3>(&mut mixer)[0], first_frame);
        }

        let hit = Strike {
            attacker_is_player: true,
            target_alive: true,
            guarded: false,
        };
        let guard = Strike {
            attacker_is_player: false,
            guarded: true,
            ..hit
        };
        for (strike, first_frame) in [(hit, [centre + 0.0625, centre]), (guard, [0.0625, 0.125])] {
            let mut playback =
                SoundPlayback::new(&mut mixer, &table, &mut assets).with_probe(&mut probe, listener, curve);
            audio.strike(&mut playback, attacker, target, strike).unwrap();
            close(render::<3>(&mut mixer)[0], first_frame);
        }

        let mut playback =
            SoundPlayback::new(&mut mixer, &table, &mut assets).with_probe(&mut probe, listener, curve);
        audio
            .strike(
                &mut playback,
                attacker,
                target,
                Strike {
                    target_alive: false,
                    ..guard
                },
            )
            .unwrap();
        assert_eq!(
            audio
                .animation_event(&mut playback, target, Dying, Sound1)
                .unwrap(),
            None
        );
        let first = audio
            .animation_event(&mut playback, target, Dying, Sound0)
            .unwrap()
            .unwrap();
        let second = audio
            .animation_event(&mut playback, target, Dying, Sound0)
            .unwrap()
            .unwrap();
        assert_ne!(first, second);
        close(render::<3>(&mut mixer)[0], [0.125, 0.0]);
        let mut playback =
            SoundPlayback::new(&mut mixer, &table, &mut assets).with_probe(&mut probe, listener, curve);
        audio.strike(&mut playback, attacker, target, guard).unwrap();
        close(render::<3>(&mut mixer)[0], [0.0625, 0.125]);

        let mut playback =
            SoundPlayback::new(&mut mixer, &table, &mut assets).with_probe(&mut probe, listener, curve);
        audio.strike_blow(&mut playback, attacker, target, true).unwrap();
        close(render::<3>(&mut mixer)[0], [centre; 2]);

        let offset = [-2.0, 0.0, 0.0];
        let expected = [
            (3, 13, start, 1.0, 0.0),
            (6, 11, end, 0.25, -1.0),
            (9, 11, end, 0.25, -1.0),
            (12, 15, start, 1.0, 0.0),
            (15, 15, start, 1.0, 0.0),
            (21, 14, start, 1.0, 0.0),
            (21, 12, end, 0.25, -1.0),
            (24, 14, offset, 0.5, 1.0),
            (24, 16, end, 0.25, -1.0),
            (27, 20, end, 0.25, -1.0),
            (27, 19, end, 0.25, -1.0),
            (30, 14, offset, 0.5, 1.0),
            (30, 17, end, 0.25, -1.0),
            (33, 14, start, 1.0, 0.0),
        ];
        assert_eq!(probe.records().len(), expected.len());
        for (record, (frame, id, position, gain, pan)) in probe.drain().zip(expected) {
            assert_eq!(record.time, f64::from(frame) / f64::from(SAMPLE_RATE));
            assert_eq!(record.sound_id, id);
            assert_eq!(record.voice_kind, VoiceKind::Positional);
            assert_eq!(record.position, Some(position));
            assert_eq!(record.gain, gain);
            assert_eq!(record.pan, pan);
        }
        assert!(probe.records().is_empty());
    }

    #[test]
    fn t_aud_04_guarded_strikes_use_two_thirds_rule_over_10000_seeded_draws() {
        let table = sound_table(&[(1, "upper", 0), (2, "lower", 0), (3, "shield", 0)]);
        let slots = SoundSlots {
            upper_armour: 1,
            lower_armour: 2,
            shield: 3,
            ..Default::default()
        };
        let attacker = CharacterSound {
            id: 101,
            position: [0.0; 3],
            slots: &slots,
        };
        let target = CharacterSound {
            id: 102,
            position: [1.0, 0.0, 0.0],
            slots: &slots,
        };
        let mut audio = CharacterSounds::new(2026, 6.0, SlotRanges::default()).unwrap();
        let mut mixer = mixer();
        audio.update_slots(&mut mixer, target, false, true);
        let mut assets = Assets;
        let mut probe = SoundProbe::new(mixer.frame());
        let mut playback = SoundPlayback::new(&mut mixer, &table, &mut assets).with_probe(
            &mut probe,
            Listener::default(),
            Attenuation::default(),
        );
        let strike = Strike {
            attacker_is_player: false,
            target_alive: true,
            guarded: true,
        };
        for _ in 0..10_000 {
            audio.strike(&mut playback, attacker, target, strike).unwrap();
        }
        let records = probe.records();
        assert_eq!(records.len(), 10_000);
        assert!(records.iter().all(|entry| matches!(entry.sound_id, 1 | 2)));
        let upper = records.iter().filter(|entry| entry.sound_id == 1).count();
        assert_eq!(upper, 6671);
        let fraction = upper as f64 / 10_000.0;
        assert!((fraction / (2.0 / 3.0) - 1.0).abs() <= 0.01, "{fraction}");
    }

    #[test]
    fn t_aud_04_armour_fallback_keeps_the_order_for_each_branch() {
        for (upper_armour, lower_armour, shield, first, second) in [
            (1, 2, 3, (Slot::Upper, 1), (Slot::Lower, 2)),
            (1, 0, 3, (Slot::Upper, 1), (Slot::Shield, 3)),
            (0, 2, 3, (Slot::Lower, 2), (Slot::Lower, 2)),
            (0, 0, 3, (Slot::Shield, 3), (Slot::Shield, 3)),
            (1, 0, 0, (Slot::Upper, 1), (Slot::Upper, 1)),
            (0, 0, 0, (Slot::Struck, 4), (Slot::Struck, 4)),
        ] {
            let slots = SoundSlots {
                struck: 4,
                upper_armour,
                lower_armour,
                shield,
                ..Default::default()
            };
            let mut audio = CharacterSounds::new(42, 6.0, SlotRanges::default()).unwrap();
            for (slot, id) in [first, second] {
                let selected = audio.armour(&slots);
                assert_eq!(selected as u8, slot as u8);
                assert_eq!(slots.get(selected), id);
            }
        }
    }

    #[test]
    fn t_aud_04_slots_use_3d_hysteresis_and_release_voices_but_death_is_a_one_shot() {
        let table = sound_table(&[(1, "step", 0), (2, "death", 0)]);
        let slots = SoundSlots {
            movement: 1,
            death: [2, 2],
            ..Default::default()
        };
        let mut audio = CharacterSounds::new(42, 6.0, SlotRanges::default()).unwrap();
        let mut mixer = mixer();
        let mut assets = Assets;
        let mut previous = None;
        for (height, is_player, alive, filled) in [
            (20.0, false, true, false),
            (16.0, false, true, false),
            (15.0, false, true, true),
            (32.0, false, true, true),
            (33.0, false, true, false),
            (20.0, false, true, false),
            (15.0, false, true, true),
            (15.0, false, false, false),
            (40.0, true, true, true),
            (40.0, true, false, false),
        ] {
            let character = CharacterSound {
                id: 101,
                position: [0.0, height, 0.0],
                slots: &slots,
            };
            audio.update_slots(&mut mixer, character, is_player, alive);
            if let Some(voice) = previous {
                assert_eq!(mixer.is_playing(voice), filled);
            }
            let mut playback = SoundPlayback::new(&mut mixer, &table, &mut assets);
            previous = audio
                .animation_event(&mut playback, character, SoundAction::Moving, EventKind::Sound0)
                .unwrap();
            assert_eq!(previous.is_some(), filled, "height {height}, alive {alive}");
        }

        let corpse = CharacterSound {
            id: 101,
            position: [0.0, 100.0, 0.0],
            slots: &slots,
        };
        audio.update_slots(&mut mixer, corpse, false, false);
        let mut playback = SoundPlayback::new(&mut mixer, &table, &mut assets);
        let death = audio
            .animation_event(&mut playback, corpse, SoundAction::Dying, EventKind::Sound0)
            .unwrap()
            .unwrap();
        audio.remove_character(&mut mixer, corpse.id);
        assert!(mixer.is_playing(death));
        assert_eq!(render::<3>(&mut mixer), [[0.0; 2]; 3]);
        assert!(!mixer.is_playing(death));

        assert!(
            CharacterSounds::new(
                42,
                6.0,
                SlotRanges {
                    fill: 32.0,
                    empty: 16.0
                }
            )
            .is_err()
        );
    }

    fn close(actual: [f32; 2], expected: [f32; 2]) {
        for (actual, expected) in actual.into_iter().zip(expected) {
            assert!((actual - expected).abs() < 1e-6, "{actual} != {expected}");
        }
    }
}
