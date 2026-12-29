//! Replay the combat rule calls with the calculator's own RNG.

use std::collections::BTreeMap;

use cs_bot::proto::{AttackOutcome, EntityId, LootAvailable, ServerMessage};
use cs_script::Rng;

use super::{A, Arg, B, Command, Reply, Session, WORLD, column, receive, rules};

type Calls = BTreeMap<String, Vec<Vec<Arg>>>;

pub(super) struct Death {
    pub bundles: Vec<LootAvailable>,
    pub source: Option<(Arg, Arg)>,
}

pub(super) async fn watch(session: &Session<'_>) {
    let rules = ["hit_chance", "damage", "wear_amount", "loot_owner", "drop_money"]
        .map(str::to_owned)
        .to_vec();
    assert!(matches!(
        session
            .server
            .test_combat(WORLD, session.scenario.zone, Command::WatchRuleInputs(rules))
            .await,
        Some(Reply::Applied),
    ));
}

pub(super) async fn kill(session: &mut Session<'_>, npc: EntityId, rng: &Rng) -> Death {
    let zone = session.scenario.zone;
    let attacker = session.a.id;
    let mut bundles = Vec::new();
    for round in 0..600 {
        let ticks = u64::from(session.server.config().worlds[0].tick_rate_hz);
        if session.external {
            // Use normal strikes without letting unrelated NPC AI advance the zone RNG.
            let command = Command::Strike {
                attacker,
                target: npc,
            };
            assert!(session.server.test_combat(WORLD, zone, command).await.is_some());
        } else if round == 0 {
            // The first strike falls while the `AttackStart` is handled (WLD-080, Q-2553): this
            // round reads it, and its kill, as the later rounds read those of their ticks.
            session.a.attack_start(npc).unwrap();
        } else {
            let command = Command::AdvanceTicks(ticks);
            assert!(session.server.test_combat(WORLD, zone, command).await.is_some());
        }
        let mut calls = if session.external {
            let Some(Reply::RuleInputs(calls)) = session
                .server
                .test_combat(WORLD, zone, Command::TakeRuleInputs)
                .await
            else {
                panic!("missing strike rule inputs");
            };
            calls
        } else {
            Calls::new()
        };
        let mut expected = if session.external && session.scenario.strike_draws.is_none() {
            replay_strike(session, &mut calls, rng)
        } else {
            None
        };
        let fixed_draws = if session.external {
            session.scenario.strike_draws
        } else {
            Some(1)
        };
        wear(session, calls.remove("wear_amount").unwrap_or_default());

        let mut death = None;
        session.a.target_hp(attacker).unwrap();
        receive(&mut session.a, |message| match message {
            ServerMessage::TargetHp(hp) if hp.id == attacker => Some(()),
            ServerMessage::AttackResult(hit) if hit.attacker == attacker && hit.target == npc => {
                if let Some(draws) = fixed_draws {
                    for _ in 0..draws {
                        let _ = rng.next_u64();
                    }
                } else {
                    assert_eq!(expected.take(), Some((hit.result, hit.damage)), "strike on {npc}");
                }
                None
            }
            ServerMessage::Death(dead) => {
                assert_ne!(dead.id, attacker, "A died fighting monster {npc}");
                if dead.id == npc {
                    assert!(death.replace(dead.killer).is_none(), "duplicate death for {npc}");
                }
                None
            }
            ServerMessage::LootAvailable(available) => {
                bundles.push(available);
                None
            }
            _ => None,
        })
        .await;
        assert!(expected.is_none(), "strike result missing for {npc}");
        if let Some(killer) = death {
            assert_eq!(killer, Some(attacker));
            let source = session
                .external
                .then(|| loot_source(session, &mut calls))
                .flatten();
            return Death { bundles, source };
        }
    }
    panic!("A did not kill monster {npc}; check attackability, reach, gear and CS_M8_EXIT_LEVEL");
}

fn one_call(calls: &mut Calls, name: &str) -> Option<Vec<Arg>> {
    calls.remove(name).map(|calls| {
        let [call] = calls
            .try_into()
            .unwrap_or_else(|calls: Vec<_>| panic!("expected one {name} call, got {}", calls.len()));
        call
    })
}

fn replay_strike(session: &Session<'_>, calls: &mut Calls, rng: &Rng) -> Option<(AttackOutcome, u32)> {
    let mut chance = one_call(calls, "hit_chance")?;
    assert_eq!(chance.last(), Some(&Arg::Nil), "hit RNG placeholder");
    *chance.last_mut().unwrap() = Arg::Rng(rng.clone());
    let grade = session.rules.evaluate("hit_chance", &chance);
    let mut damage = one_call(calls, "damage").expect("damage rule after hit_chance");
    assert_eq!(damage[2].field("grade").as_ref(), Some(&grade));
    assert_eq!(damage.last(), Some(&Arg::Nil), "damage RNG placeholder");
    *damage.last_mut().unwrap() = Arg::Rng(rng.clone());
    let output = session.rules.evaluate("damage", &damage);
    let hp =
        |value: &Arg| u32::try_from(value.field("hp").and_then(|value| value.as_int()).unwrap()).unwrap();
    let result = match grade.as_str() {
        Some("miss") => AttackOutcome::Miss,
        Some("critical") => AttackOutcome::Critical,
        Some("normal" | "success") => AttackOutcome::Hit,
        other => panic!("invalid hit grade {other:?}"),
    };
    Some((result, hp(&output).min(hp(&damage[1]))))
}

fn loot_source(session: &Session<'_>, calls: &mut Calls) -> Option<(Arg, Arg)> {
    let owner = rules::owner(session.a.character, session.scenario.nation);
    if session.rules.is_scripted("loot_owner") {
        let args = one_call(calls, "loot_owner").expect("loot_owner at NPC death");
        let result = session.rules.evaluate("loot_owner", &args);
        if result == Arg::Nil {
            assert!(!calls.contains_key("drop_money"), "unowned death must not roll");
            return None;
        }
        assert_eq!(result.field("kind"), owner.field("kind"), "solo loot owner kind");
        assert_eq!(result.field("id"), owner.field("id"), "solo loot owner ID");
    }
    // Use the death snapshot, not a reconstructed NPC with guessed vitals.
    // The subsequent random draws, table traversal and contents are independent.
    let [npc, actual_owner, _] = one_call(calls, "drop_money")
        .expect("drop_money at owned NPC death")
        .try_into()
        .unwrap();
    assert_eq!(actual_owner, owner, "drop rule owner");
    Some((npc, owner))
}

fn wear(session: &mut Session<'_>, calls: Vec<Vec<Arg>>) {
    let step = u32::try_from(session.config("items.durability_notify_step", 1))
        .unwrap()
        .max(1);
    for args in calls {
        let [_, character, item, _] = args.as_slice() else {
            panic!("wear_amount arguments")
        };
        let id = character.field("id").and_then(|value| value.as_int()).unwrap();
        let number = item.field("id").and_then(|value| value.as_int()).unwrap();
        let (balance, name) = if id == i64::from(session.a.id) {
            (&mut session.a_balance, A)
        } else {
            assert_eq!(id, i64::from(session.b.id), "unexpected character wear");
            (&mut session.b_balance, B)
        };
        let (&place, worn) = balance
            .carried
            .iter_mut()
            .find(|((area, _), worn)| *area == session.layout.worn && i64::from(worn.number) == number)
            .expect("wear on a tracked worn item");
        let old = worn.durability;
        assert_eq!(item.field("durability"), Some(Arg::Int(old.into())));
        let break_at_zero =
            matches!(item.field("flags"), Some(Arg::Flags(flags)) if flags.contains("break_at_zero"));
        let Some(loss) = session.rules.call("wear_amount", || args) else {
            continue;
        };
        let loss = u32::try_from(rules::unsigned(loss)).unwrap();
        if loss == 0 {
            continue;
        }
        worn.durability = old.saturating_sub(loss);
        let max = column(session.catalog.resolve(worn.number).unwrap(), "durability_max");
        let band = |durability| (u64::from(durability) * 100 / u64::from(max)) / u64::from(step);
        if worn.durability == 0 || band(old) != band(worn.durability) {
            balance.unadvertised_wear.remove(&place);
        } else {
            balance.unadvertised_wear.entry(place).or_insert(old);
        }
        if worn.durability == 0 && break_at_zero {
            let broken = balance.carried.remove(&place).unwrap();
            session.audit.transfer("wear_break", name, "", Some(broken), 0);
        }
    }
}
