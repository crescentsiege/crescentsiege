use cs_profile::{Profile, ProfileValue};

use crate::data::skills::WeaponHand;

#[derive(Debug)]
pub(in crate::zone) struct Settings {
    pub(super) range_margin: f64,
    pub(super) ground_margin: f64,
    pub(super) target_radius: bool,
    pub(super) caster_radius: bool,
    pub(super) range_tolerance: f64,
    pub(super) move_tolerance: f64,
    pub(super) cooldown_tolerance: f64,
    pub(super) global_cooldown: f64,
    pub(super) miss_resets_cooldown: bool,
    pub(super) cast_while_protected: bool,
    pub(super) background_max: usize,
    pub(super) hit_report_early: f64,
    pub(super) ground_hit_radius: f64,
    /// `skills.ground_flight_hits = first` (SKS-038, Q-2464): a ground cast's projectile that meets
    /// an enemy near its line lands at once on that one alone.
    pub(super) ground_flight_first: bool,
    /// `skills.straight_shots` (SKS-038, Q-2650): a player's shot of motion `point` at a target flies straight to
    /// where the target stood at the fire, hits what it meets on the way, and each of its projectiles lands on its
    /// own.
    pub(super) straight_shots: bool,
    /// `skills.straight_wait` (SKS-038, Q-2650): the seconds after a straight shot's landing the server waits for
    /// its report before it decides.
    pub(super) straight_wait: f64,
    pub(in crate::zone) stealth_despawn_delay: f64,
    pub(super) area_target_radius: bool,
    pub(super) area_skip_protected: bool,
    /// `skills.whole_point` (SKS-050, Q-2570): a `SkillCast`'s aim point loses the fraction of
    /// its x and z when the request is accepted ([`Settings::accepted_point`]).
    pub(super) whole_point: bool,
    pub(super) statuses_max: usize,
    pub(super) over_time_max: usize,
    pub(super) stun_status: Option<String>,
    pub(in crate::zone) heal_notice_range: f64,
    pub(super) auto_attack_gap: f64,
    pub(super) auto_attack: Vec<AutoAttack>,
    /// `skills.busy_through_action` (SKS-034, Q-1261): swings also pause for `action_time` after a main fire.
    pub(super) busy_through_action: bool,
    /// `skills.auto_attack_on_fail = continue` (SKS-039, Q-1293): a failed automatic cast keeps auto-attack on.
    pub(in crate::zone) auto_attack_continue: bool,
    /// `skills.auto_attack_target_lost = fires` (SKS-039, Q-2436): an automatic cast whose target dies
    /// or vanishes while it casts goes on, fires where the target last was and hits nothing.
    pub(super) auto_attack_target_lost_fires: bool,
    /// `skills.weapon_at_fire` (SKS-036, Q-2436): whether the fire checks the weapon again; when
    /// false, a weapon changed during the cast does not end it.
    pub(super) weapon_at_fire: bool,
    /// `skills.interrupt_on = strikes_and_flagged` (SKS-035, Q-1605): every resolved enemy strike
    /// and the hits of `interrupts_casts` skills roll the `hit` interruption instead of hp loss.
    pub(in crate::zone) interrupt_on_strikes: bool,
    /// `skills.queue_classes` (SKS-039, SKC-035, Q-2565): the classes whose main skill sent behind
    /// an automatic cast is held and starts instead of the next one.
    pub(super) queue_classes: Vec<u16>,
}

#[derive(Debug)]
pub(super) struct AutoAttack {
    pub(super) weapon_kinds: Vec<u16>,
    pub(super) classes: Vec<u16>,
    pub(super) skill: u32,
    pub(super) hand: WeaponHand,
}

impl Settings {
    pub(in crate::zone) fn load(profile: &Profile) -> Self {
        let range_margin = profile.float("skills.range_margin").unwrap_or_default();
        let auto_attack = match profile.get("skills.auto_attack") {
            Some(ProfileValue::List(rows)) => rows.iter().filter_map(auto_attack).collect(),
            _ => Vec::new(),
        };
        Self {
            range_margin,
            ground_margin: profile
                .float("skills.range_margin_ground")
                .unwrap_or(range_margin),
            target_radius: profile.bool("skills.range_target_radius").unwrap_or(true),
            caster_radius: profile.bool("skills.range_caster_radius").unwrap_or(false),
            range_tolerance: profile.float("skills.range_tolerance").unwrap_or(1.0),
            move_tolerance: profile.float("skills.move_tolerance").unwrap_or(0.1),
            cooldown_tolerance: profile.float("skills.cooldown_tolerance").unwrap_or_default(),
            global_cooldown: profile.float("skills.global_cooldown").unwrap_or_default(),
            miss_resets_cooldown: profile.bool("skills.miss_resets_cooldown").unwrap_or(false),
            cast_while_protected: profile.bool("skills.cast_while_protected").unwrap_or(false),
            background_max: profile.int("skills.background_max").unwrap_or(4) as usize,
            hit_report_early: profile.float("skills.hit_report_early").unwrap_or(0.3),
            ground_hit_radius: profile.float("skills.ground_hit_radius").unwrap_or(2.0),
            ground_flight_first: profile.str("skills.ground_flight_hits") == Some("first"),
            straight_shots: profile.bool("skills.straight_shots").unwrap_or(false),
            straight_wait: profile.float("skills.straight_wait").unwrap_or(1.0),
            stealth_despawn_delay: profile.float("skills.stealth_despawn_delay").unwrap_or(0.3),
            area_target_radius: profile.bool("skills.area_target_radius").unwrap_or(false),
            area_skip_protected: profile.bool("skills.area_skip_protected").unwrap_or(false),
            whole_point: profile.bool("skills.whole_point").unwrap_or(false),
            statuses_max: profile.int("skills.statuses_max").unwrap_or(64) as usize,
            over_time_max: profile.int("skills.over_time_max").unwrap_or(20) as usize,
            stun_status: profile.str("skills.stun_status").map(str::to_owned),
            heal_notice_range: profile.float("npc.heal_notice_range").unwrap_or_default(),
            auto_attack_gap: profile.float("skills.auto_attack_gap").unwrap_or_default(),
            auto_attack,
            busy_through_action: profile.bool("skills.busy_through_action").unwrap_or(false),
            auto_attack_continue: profile.str("skills.auto_attack_on_fail") == Some("continue"),
            auto_attack_target_lost_fires: profile.str("skills.auto_attack_target_lost") == Some("fires"),
            weapon_at_fire: profile.bool("skills.weapon_at_fire").unwrap_or(true),
            interrupt_on_strikes: profile.str("skills.interrupt_on") == Some("strikes_and_flagged"),
            queue_classes: profile
                .list("skills.queue_classes")
                .unwrap_or_default()
                .iter()
                .filter_map(|class| match class {
                    ProfileValue::Int(class) => u16::try_from(*class).ok(),
                    _ => None,
                })
                .collect(),
        }
    }
}

impl Settings {
    /// SKS-050 (Q-2570): the aim point a `SkillCast` request is accepted with. Under
    /// `skills.whole_point` its x and z lose their fraction, toward 0, before SKS-033's range
    /// test; y is kept. Otherwise the point as sent.
    pub(super) fn accepted_point(&self, point: [f32; 3]) -> [f32; 3] {
        if self.whole_point {
            whole_point(point)
        } else {
            point
        }
    }
}

/// `point` with the fraction of x and z dropped, toward 0; a result of zero is +0.
fn whole_point([x, y, z]: [f32; 3]) -> [f32; 3] {
    // Adding +0 turns the -0 of a truncated -0.6 into +0.
    [x.trunc() + 0.0, y, z.trunc() + 0.0]
}

fn auto_attack(row: &ProfileValue) -> Option<AutoAttack> {
    let ProfileValue::Record(fields) = row else {
        return None;
    };
    let ProfileValue::Int(skill) = fields.get("skill")? else {
        return None;
    };
    let ids = |name| {
        let ProfileValue::List(values) = fields.get(name)? else {
            return None;
        };
        values
            .iter()
            .map(|value| match value {
                ProfileValue::Int(value) => u16::try_from(*value).ok(),
                _ => None,
            })
            .collect()
    };
    Some(AutoAttack {
        weapon_kinds: ids("weapon_kinds")?,
        classes: ids("classes")?,
        skill: u32::try_from(*skill).ok()?,
        hand: match fields.get("hand") {
            Some(ProfileValue::Str(hand)) if hand == "right" => WeaponHand::Right,
            Some(ProfileValue::Str(hand)) if hand == "left" => WeaponHand::Left,
            _ => WeaponHand::Either,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::whole_point;

    /// SKS-050 (Q-2570): x and z lose their fraction toward 0, y is kept, and -0.6 becomes +0.
    #[test]
    fn sks_050_q_2570_a_whole_point_drops_the_fraction_of_x_and_z_toward_zero() {
        assert_eq!(whole_point([130.73, 2.5, -130.04]), [130.0, 2.5, -130.0]);
        assert_eq!(whole_point([-130.9, -0.75, 0.6]), [-130.0, -0.75, 0.0]);
        let [x, _, z] = whole_point([-0.6, 0.0, -0.99]);
        assert_eq!((x.to_bits(), z.to_bits()), (0.0f32.to_bits(), 0.0f32.to_bits()));
        assert_eq!(whole_point([12.0, 1.25, -4.0]), [12.0, 1.25, -4.0]);
    }
}
