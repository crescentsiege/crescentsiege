//! Evaluate the release in a separate rule host. Rule inputs captured by test-hooks
//! contain neither outputs nor the live RNG. Target selection and changes to vitals
//! are calculated here, so a plausible-looking SkillEffect is insufficient to pass.

use std::collections::{BTreeMap, VecDeque};

use cs_bot::proto::{EntityId, SkillHit, SkillHitResult as Hit};
use cs_script::{Rng, Value as V};
use cs_server::{
    content::ContentBundle,
    data::skills::{Affects, EffectCenter, EffectKind, EffectStat, HitMode, Skill, SkillEffect},
};

use super::super::m8_exit::rules::{Rules, row_view};

pub(super) type Calls = BTreeMap<String, VecDeque<Vec<V>>>;

#[derive(Clone)]
pub(super) struct Actor {
    pub id: EntityId,
    pub hp: u32,
    pub mp: u32,
    pub view: V,
}

impl Actor {
    pub fn pos(&self) -> [f32; 3] {
        let Some(V::List(position)) = self.view.field("position") else {
            panic!("missing entity position");
        };
        std::array::from_fn(|index| position[index].as_real().unwrap() as f32)
    }

    pub fn npc(&self) -> bool {
        self.view.field("kind").unwrap().as_str() != Some("player")
    }

    pub fn maximum(&self, stat: &str) -> u32 {
        unsigned(&self.view, stat).unwrap()
    }

    fn cast_speed(&self) -> f64 {
        let base = if self.npc() {
            1.0
        } else {
            self.view
                .field("stats")
                .and_then(|stats| stats.field("cast_speed"))
                .and_then(|speed| speed.as_real())
                .filter(|speed| speed.is_finite() && *speed >= 0.0)
                .unwrap_or(1.0)
        };
        let Some(V::List(statuses)) = self.view.field("statuses") else {
            return base;
        };
        let factor = statuses
            .into_iter()
            .filter_map(|status| match status.field("mods") {
                Some(V::List(mods)) => Some(mods),
                _ => None,
            })
            .flatten()
            .filter(|modifier| modifier.field("value").as_ref().and_then(V::as_str) == Some("cast_speed"))
            .map(|modifier| modifier.field("percent").unwrap().as_real().unwrap() / 100.0)
            .product::<f64>();
        base * factor
    }

    fn immune(&self, content: &ContentBundle) -> bool {
        self.view.field("protected").and_then(|v| v.as_bool()) == Some(true)
            || self
                .view
                .field("states")
                .is_some_and(|states| matches!(states, V::Flags(flags) if flags.contains("invulnerable")))
            || self
                .view
                .field("template")
                .and_then(|template| template.field("flags"))
                .is_some_and(|flags| matches!(flags, V::Flags(flags) if flags.contains("invulnerable")))
            || (content.profile.bool("combat.gm_immune").unwrap_or(true)
                && unsigned(&self.view, "gm").unwrap_or(0) >= 2)
    }

    pub fn hit(&self, after: &Self, result: Hit) -> SkillHit {
        let delta = |before, after| {
            (i64::from(after) - i64::from(before)).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
        };
        SkillHit {
            target: self.id,
            result,
            hp: delta(self.hp, after.hp),
            mp: delta(self.mp, after.mp),
            hp_pct: (100 * u64::from(after.hp.min(after.maximum("hp_max")))
                / u64::from(after.maximum("hp_max").max(1))) as u8,
        }
    }

    pub fn change(&mut self, hp: i64, mp: i64) {
        let apply =
            |before: u32, delta: i64, max: u32| (i64::from(before) + delta).clamp(0, i64::from(max)) as u32;
        self.hp = apply(self.hp, hp, self.maximum("hp_max"));
        self.mp = apply(self.mp, mp, self.maximum("mp_max"));
    }
}

#[derive(Clone, Copy)]
pub(super) struct Periodic {
    pub target: EntityId,
    pub interval: f64,
    pub count: u16,
    pub change: i32,
    pub stat: EffectStat,
    pub affects_vitals: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Status {
    pub target: EntityId,
    pub id: u16,
    pub duration: f64,
}

#[derive(Clone, Copy)]
pub(super) struct Cost {
    pub hp: u32,
    pub mp: u32,
    pub item: Option<u32>,
    pub count: u16,
}

pub(super) struct Oracle {
    pub rules: Rules,
    pub rng: Rng,
}

pub(super) fn unsigned(value: &V, field: &str) -> Option<u32> {
    value.field(field)?.as_int()?.try_into().ok()
}

fn signed(value: &V, field: &str) -> i64 {
    value.field(field).and_then(|v| v.as_int()).unwrap_or(0)
}

pub(super) fn seconds(seconds: f64) -> u64 {
    (seconds as f32 * 20.0).ceil() as u64
}

pub(super) fn distance(a: [f32; 3], b: [f32; 3]) -> f64 {
    (f64::from(a[0]) - f64::from(b[0])).hypot(f64::from(a[2]) - f64::from(b[2]))
}

impl Oracle {
    pub fn call(&self, name: &str, mut args: Vec<V>, random: bool) -> V {
        if random {
            assert_eq!(args.last(), Some(&V::Nil), "{name} RNG placeholder");
            *args.last_mut().unwrap() = V::Rng(self.rng.clone());
        }
        self.rules.evaluate(name, &args)
    }

    pub fn relation(&self, content: &ContentBundle, a: &Actor, b: &Actor) -> String {
        if let Some(value) = self
            .rules
            .call("relation", || vec![a.view.clone(), b.view.clone()])
        {
            return value.as_str().unwrap().to_owned();
        }
        if a.id == b.id {
            return "self".into();
        }
        let same_nation = a.view.field("nation") == b.view.field("nation");
        let friends = if a.npc() == b.npc() {
            same_nation
        } else {
            let npc = if a.npc() { a } else { b };
            let attackable = npc.view.field("template").unwrap().field("attackable");
            npc.hp == 0
                || attackable == Some(V::Bool(false))
                || (same_nation && content.profile.bool("combat.protect_own_nation").unwrap_or(true))
        };
        if friends { "friend" } else { "enemy" }.into()
    }

    pub fn timing(
        &self,
        content: &ContentBundle,
        skill: &Skill<'_>,
        actor: &Actor,
        args: Option<Vec<V>>,
    ) -> (f64, f64) {
        let rule = args.map(|args| self.call("skill_timing", args, false));
        let mut duration = rule
            .as_ref()
            .and_then(|v| v.field("cast_time"))
            .and_then(|v| v.as_real())
            .unwrap_or_else(|| {
                if skill.cast_time == 0.0 {
                    0.0
                } else {
                    f64::from(skill.cast_time) / actor.cast_speed()
                }
            });
        if actor.npc() {
            duration = duration.max(content.profile.float("npc.cast_min").unwrap_or(0.05));
        }
        let cooldown = rule
            .and_then(|v| v.field("cooldown"))
            .and_then(|v| v.as_real())
            .unwrap_or(f64::from(skill.cooldown));
        (
            if duration > 0.0 {
                duration.clamp(0.05, 60.0)
            } else {
                0.0
            },
            cooldown,
        )
    }

    pub fn cost(
        &self,
        content: &ContentBundle,
        skill: &Skill<'_>,
        actor: &Actor,
        args: Option<Vec<V>>,
    ) -> Cost {
        let rule = args.map(|args| self.call("skill_cost", args, false));
        let field = |key| rule.as_ref().and_then(|v| unsigned(v, key));
        Cost {
            hp: field("hp").unwrap_or(skill.hp_cost),
            mp: if !actor.npc() || content.profile.bool("npc.skill_mp").unwrap_or(false) {
                field("mp").unwrap_or(skill.mp_cost)
            } else {
                0
            },
            item: if actor.npc() {
                None
            } else if rule.is_some() {
                field("item")
            } else {
                skill.item
            },
            count: field("item_count").map_or(skill.item_count, |count| count.try_into().unwrap()),
        }
    }

    pub fn strike(&self, calls: &mut Calls) {
        while let Some(hit) = pop(calls, "hit_chance") {
            let grade = self.call("hit_chance", hit, true);
            let damage = pop(calls, "damage").expect("a strike must evaluate damage");
            assert_eq!(damage[2].field("grade"), Some(grade));
            self.call("damage", damage, true);
        }
    }

    pub fn npc_action(&self, calls: &mut Calls) -> Vec<V> {
        calls
            .remove("npc_action")
            .into_iter()
            .flatten()
            .map(|args| self.call("npc_action", args, true))
            .collect()
    }
}

pub(super) fn pop(calls: &mut Calls, rule: &str) -> Option<Vec<V>> {
    calls.get_mut(rule)?.pop_front()
}

pub(super) fn row_args(
    caster: &Actor,
    target: &Actor,
    skill: &Skill<'_>,
    effect: &SkillEffect<'_>,
) -> Vec<V> {
    vec![
        caster.view.clone(),
        target.view.clone(),
        row_view(skill.columns()),
        row_view(effect.columns()),
    ]
}

pub(super) struct Landing<'a, 'data> {
    pub oracle: &'a Oracle,
    pub content: &'a ContentBundle,
    pub skill: &'a Skill<'data>,
    pub caster: EntityId,
    pub target: Option<EntityId>,
    pub point: Option<[f32; 3]>,
    pub party: Option<[EntityId; 2]>,
    pub actors: BTreeMap<EntityId, Actor>,
    pub calls: Calls,
    pub periodic: Vec<Periodic>,
    pub statuses: Vec<Status>,
}

impl Landing<'_, '_> {
    pub fn entries(&mut self) -> Vec<SkillHit> {
        let before = self.actors.clone();
        let mut results = Vec::new();
        let mut missed = BTreeMap::new();
        let effects = self.content.server_data.skills.effects.as_ref().unwrap();
        for effect in effects.for_skill(self.skill.id) {
            for id in self.targets(&effect) {
                let index = results.iter().position(|(target, _)| *target == id);
                if index.is_none() && results.len() == 256 {
                    continue;
                }
                let result = if effect.after_hit && missed.contains_key(&id) {
                    Hit::Miss
                } else {
                    let hp = self.actors[&id].hp;
                    let result = self.effect(&effect, id);
                    if effect.kind == EffectKind::Strike && (result == Hit::Miss || self.actors[&id].hp == hp)
                    {
                        missed.insert(id, ());
                    }
                    result
                };
                match index {
                    Some(index) if priority(result) > priority(results[index].1) => results[index].1 = result,
                    None => results.push((id, result)),
                    _ => (),
                }
            }
        }
        results
            .into_iter()
            .map(|(id, result)| before[&id].hit(&self.actors[&id], result))
            .collect()
    }

    fn targets(&self, effect: &SkillEffect<'_>) -> Vec<EntityId> {
        let source = &self.actors[&self.caster];
        let affects = effect.affects.unwrap_or(self.skill.affects);
        let eligible = |target: &Actor| {
            if target.hp == 0 && affects != Affects::DeadFriends {
                return false;
            }
            let relation = || self.oracle.relation(self.content, source, target);
            match affects {
                Affects::SelfOnly | Affects::Clan => source.id == target.id,
                Affects::Party => {
                    source.id == target.id
                        || self
                            .party
                            .is_some_and(|party| party.contains(&source.id) && party.contains(&target.id))
                }
                Affects::Friends => relation() != "enemy",
                Affects::FriendsOther => relation() == "friend",
                // SKS-032 also requires WLD-083 strike eligibility for a pair of
                // players. WAR-006 exempts GMs and the M9 zones use players = never.
                Affects::Enemies => (source.npc() || target.npc()) && relation() == "enemy",
                Affects::Everyone => true,
                Affects::Npcs => target.npc(),
                Affects::DeadFriends => !target.npc() && target.hp == 0 && relation() == "friend",
                Affects::Owner => false,
            }
        };
        if effect.radius == 0.0 {
            return self
                .target
                .filter(|id| self.actors.get(id).is_some_and(eligible))
                .into_iter()
                .collect();
        }
        let centre = if effect.center == EffectCenter::Caster {
            source.pos()
        } else {
            self.point
                .or_else(|| Some(self.actors.get(&self.target?)?.pos()))
                .unwrap_or_else(|| source.pos())
        };
        let skip_protected = self
            .content
            .profile
            .bool("skills.area_skip_protected")
            .unwrap_or(false);
        let target_radius = self
            .content
            .profile
            .bool("skills.area_target_radius")
            .unwrap_or(false);
        let mut targets: Vec<_> = self
            .actors
            .values()
            .filter(|actor| {
                eligible(actor) && !(skip_protected && actor.view.field("protected") == Some(V::Bool(true)))
            })
            .filter_map(|actor| {
                let gap = distance(centre, actor.pos());
                let radius = f64::from(effect.radius)
                    + if target_radius {
                        actor
                            .view
                            .field("template")
                            .and_then(|template| template.field("radius"))
                            .and_then(|radius| radius.as_real())
                            .unwrap_or(0.0)
                    } else {
                        0.0
                    };
                (gap <= radius).then_some((gap, actor.id))
            })
            .collect();
        targets.sort_by(|(a, id_a), (b, id_b)| a.total_cmp(b).then(id_a.cmp(id_b)));
        let limit = if self.skill.max_targets == 0 {
            256
        } else {
            usize::from(self.skill.max_targets)
        };
        targets.into_iter().take(limit).map(|(_, id)| id).collect()
    }

    fn eval(&mut self, name: &str, effect: &SkillEffect<'_>, id: EntityId, random: bool) -> Option<V> {
        if !self.oracle.rules.is_scripted(name) {
            return None;
        }
        let args = pop(&mut self.calls, name).unwrap_or_else(|| {
            let mut args = row_args(&self.actors[&self.caster], &self.actors[&id], self.skill, effect);
            if random {
                args.push(V::Nil);
            }
            args
        });
        assert_eq!(unsigned(&args[0], "id"), Some(self.caster), "{name} caster");
        assert_eq!(unsigned(&args[1], "id"), Some(id), "{name} target");
        self.oracle.call(name, args, random).into()
    }

    fn effect(&mut self, effect: &SkillEffect<'_>, id: EntityId) -> Hit {
        let immune = self.actors[&id].immune(self.content);
        let mut result = match effect.kind {
            EffectKind::Strike | EffectKind::Spell | EffectKind::OverTime => {
                self.vital_effect(effect, id, immune)
            }
            EffectKind::Resurrect => {
                let rule = pop(&mut self.calls, "resurrect_vitals")
                    .map(|args| self.oracle.call("resurrect_vitals", args, false));
                let actor = self.actors.get_mut(&id).unwrap();
                actor.hp = rule
                    .as_ref()
                    .and_then(|v| unsigned(v, "hp"))
                    .unwrap_or_else(|| actor.maximum("hp_max") * u32::from(effect.hp_percent) / 100)
                    .clamp(1, actor.maximum("hp_max"));
                actor.mp = rule
                    .as_ref()
                    .and_then(|v| unsigned(v, "mp"))
                    .unwrap_or_else(|| actor.maximum("mp_max") * u32::from(effect.mp_percent) / 100)
                    .min(actor.maximum("mp_max"));
                Hit::Hit
            }
            EffectKind::Script => {
                let rule = self
                    .eval(effect.rule.unwrap(), effect, id, true)
                    .expect("bound script effect");
                self.actors
                    .get_mut(&id)
                    .unwrap()
                    .change(signed(&rule, "hp"), signed(&rule, "mp"));
                hit(rule.field("result").unwrap().as_str().unwrap())
            }
            EffectKind::Warp => {
                if let Some(args) = pop(&mut self.calls, "warp_home") {
                    self.oracle.call("warp_home", args, true);
                }
                if let Some(args) = pop(&mut self.calls, "warp_allowed")
                    && self
                        .oracle
                        .call("warp_allowed", args, false)
                        .field("kind")
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .as_deref()
                        != Some("ok")
                {
                    return Hit::Refused;
                }
                Hit::Hit
            }
            _ => Hit::Hit,
        };
        if matches!(effect.kind, EffectKind::Status | EffectKind::Transform)
            || (effect.kind == EffectKind::OverTime && effect.total != 0 && self.actors[&id].hp != 0)
        {
            let beneficial = effect.beneficial.unwrap_or_else(|| {
                self.oracle
                    .relation(self.content, &self.actors[&self.caster], &self.actors[&id])
                    != "enemy"
            });
            if immune && !beneficial && effect.kind != EffectKind::OverTime {
                return Hit::Immune;
            }
            let duration = if effect.kind == EffectKind::OverTime {
                let rule = self.eval("skill_over_time", effect, id, true);
                let count = rule.as_ref().and_then(|v| unsigned(v, "ticks")).map_or(
                    (effect.duration / effect.interval).floor().clamp(1.0, 10_000.0) as u16,
                    |count| count.try_into().unwrap(),
                );
                let interval = rule
                    .as_ref()
                    .and_then(|v| v.field("interval"))
                    .and_then(|v| v.as_real())
                    .unwrap_or_else(|| effect.interval.to_string().parse().unwrap());
                let change = rule
                    .as_ref()
                    .map_or(effect.total / i32::from(count), |v| signed(v, "tick") as i32);
                let status_id = effect.status.unwrap().try_into().unwrap();
                let status = self.content.server_data.skills.status(status_id).unwrap();
                self.periodic.push(Periodic {
                    target: id,
                    interval,
                    count,
                    change,
                    stat: effect.stat,
                    affects_vitals: !self.actors[&id].npc() || status.npc_effect,
                });
                if immune && change < 0 {
                    result = Hit::Immune;
                }
                interval * f64::from(count)
            } else {
                self.eval("status_values", effect, id, false)
                    .and_then(|v| v.field("duration"))
                    .and_then(|v| v.as_real())
                    .unwrap_or(f64::from(effect.duration))
            };
            if let Some(status) = effect.status {
                self.statuses.push(Status {
                    target: id,
                    id: status.try_into().unwrap(),
                    duration,
                });
            }
        }
        result
    }

    fn vital_effect(&mut self, effect: &SkillEffect<'_>, id: EntityId, immune: bool) -> Hit {
        let strike = effect.kind == EffectKind::Strike;
        if !strike && effect.amount >= 0 {
            let amount = if effect.amount != 0 {
                self.eval("skill_heal", effect, id, false)
                    .and_then(|v| v.as_int())
                    .unwrap_or(i64::from(effect.amount))
            } else {
                0
            };
            let (hp, mp) = stat_change(effect.stat, amount);
            self.actors.get_mut(&id).unwrap().change(hp, mp);
            return Hit::Hit;
        }
        let grade = self.eval("skill_hit", effect, id, true).unwrap_or_else(|| {
            let base = match effect.hit_mode {
                HitMode::Relative => pop(&mut self.calls, "hit_chance")
                    .map_or(V::enum_name("normal"), |args| {
                        self.oracle.call("hit_chance", args, true)
                    }),
                _ => V::enum_name("normal"),
            };
            if effect.hit_mode != HitMode::Always
                && base.as_str() != Some("miss")
                && self.oracle.rng.int_in(1, 100).unwrap() > i64::from(effect.hit_percent)
            {
                V::enum_name("miss")
            } else {
                base
            }
        });
        let missed = grade.as_str() == Some("miss");
        if missed && !strike {
            return if immune { Hit::Immune } else { Hit::Miss };
        }
        let scripted_damage = pop(&mut self.calls, "skill_damage");
        if self.oracle.rules.is_scripted("skill_damage") {
            assert!(
                scripted_damage.is_some(),
                "missing skill_damage for {} order {}",
                self.skill.id,
                effect.order
            );
        }
        let script = scripted_damage.map(|args| {
            assert_eq!(args[4], grade, "damage input grade");
            self.oracle.call("skill_damage", args, true)
        });
        let (mut hp, mp, attacker_hp, attacker_mp, attacker_loss) = if let Some(damage) = script {
            damage_values(&damage, strike, effect.stat)
        } else if missed {
            (0, 0, 0, 0, 0)
        } else if strike {
            let damage = pop(&mut self.calls, "damage")
                .map(|args| self.oracle.call("damage", args, true))
                .unwrap_or(V::Nil);
            let (hp, mp, ahp, amp, loss) = damage_values(&damage, true, effect.stat);
            (
                (hp * i64::from(effect.percent) / 100 + i64::from(effect.amount)).max(0),
                mp,
                ahp,
                amp,
                loss,
            )
        } else {
            let (hp, mp) = stat_change(effect.stat, i64::from(effect.amount.unsigned_abs()));
            (hp, mp, 0, 0, 0)
        };
        if !immune {
            hp = hp.max(0);
            self.actors.get_mut(&id).unwrap().change(-hp, -mp);
        }
        let caster = self.actors.get_mut(&self.caster).unwrap();
        if caster.hp > 0 {
            caster.change(attacker_hp, attacker_mp);
            caster.change(-attacker_loss, 0);
        }
        if immune {
            Hit::Immune
        } else {
            hit(grade.as_str().unwrap())
        }
    }
}

pub(super) fn stat_change(stat: EffectStat, amount: i64) -> (i64, i64) {
    if stat == EffectStat::Hp {
        (amount, 0)
    } else {
        (0, amount)
    }
}

fn damage_values(damage: &V, strike: bool, stat: EffectStat) -> (i64, i64, i64, i64, i64) {
    (
        if strike || stat == EffectStat::Hp {
            signed(damage, "hp")
        } else {
            0
        },
        if strike || stat == EffectStat::Mp {
            signed(damage, "mp")
        } else {
            0
        },
        if strike { signed(damage, "attacker_hp") } else { 0 },
        if strike { signed(damage, "attacker_mp") } else { 0 },
        if strike {
            signed(damage, "attacker_hp_loss")
        } else {
            0
        },
    )
}

fn hit(name: &str) -> Hit {
    match name {
        "normal" | "success" | "hit" => Hit::Hit,
        "miss" => Hit::Miss,
        "critical" => Hit::Critical,
        "immune" => Hit::Immune,
        "resisted" => Hit::Resisted,
        "refused" => Hit::Refused,
        _ => panic!("unknown skill result {name}"),
    }
}

fn priority(result: Hit) -> u8 {
    match result {
        Hit::Immune => 5,
        Hit::Refused => 4,
        Hit::Resisted => 3,
        Hit::Critical => 2,
        Hit::Hit => 1,
        _ => 0,
    }
}
