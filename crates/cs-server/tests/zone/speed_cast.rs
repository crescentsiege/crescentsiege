use std::{env, path::Path};

use cs_bot::{Bot, proto::*};
use cs_formats::table::{KeyRef, Value as Cell};
use cs_script::Value;
use cs_server::server::{CombatTestCommand as Command, CombatTestReply as Reply, Server};
use cs_storage::{CharId, CharacterState, NewCharacter};

use super::{
    ReleaseOverrides, build_synthetic_release,
    login_network::{PASSWORD, fixture},
    m6_exit::{profile_release, profile_world},
    skill_requests::receive,
};

const WORLD: u16 = 1;

struct Player<'a> {
    server: &'a Server,
    bot: Bot,
    entered: EnterWorld,
    character: CharId,
}

impl Player<'_> {
    async fn drain(&mut self) -> Vec<ServerMessage> {
        // This read-only zone query follows the preceding input on the same session.
        let entity = self.entered.entity;
        self.bot.class_change_query(entity).unwrap();
        let mut messages = Vec::new();
        receive(&mut self.bot, |message| {
            if matches!(&message, ServerMessage::ClassChangeOffer(offer) if offer.npc == entity) {
                Some(())
            } else {
                messages.push(message);
                None
            }
        })
        .await;
        messages
    }

    async fn command(&self, command: Command) -> Reply {
        self.server
            .test_combat(WORLD, self.entered.zone, command)
            .await
            .unwrap()
    }

    async fn tick(&self, ticks: u64) {
        if ticks > 0 {
            assert!(matches!(
                self.command(Command::AdvanceTicks(ticks)).await,
                Reply::TickTimes { .. }
            ));
        }
    }

    async fn run(&mut self, ticks_per_report: u64, step: f64, reports: u16) -> Option<u16> {
        let zone = self.entered.zone;
        self.server
            .place_character_for_test(self.character, zone, self.entered.position, self.entered.heading)
            .await
            .unwrap();
        let placement = receive(&mut self.bot, |message| match message {
            ServerMessage::Teleport(teleport) => Some(teleport),
            _ => None,
        })
        .await;
        let [x, y, z] = placement.position;
        for seq in 1..=reports {
            let point = [x + (step * f64::from(seq)) as f32, y, z];
            let Reply::GroundPoint(position) = self.command(Command::GroundPoint(point)).await else {
                unreachable!("movement path must have ground");
            };
            self.tick(ticks_per_report - 1).await;
            self.bot
                .move_input(MoveInput {
                    seq,
                    tick: 0,
                    position,
                    heading: placement.heading,
                    mode: MoveMode::Run,
                    speed: None,
                })
                .unwrap();
            // One barrier queues the input before the manual tick. The other reads its result.
            self.drain().await;
            self.tick(1).await;
            if let Some(correction) = self.drain().await.into_iter().find_map(|message| match message {
                ServerMessage::MoveCorrection(correction) => Some(correction),
                _ => None,
            }) {
                assert_eq!(correction.seq, seq);
                return Some(seq);
            }
        }
        let Reply::RuleEntity(view) = self.command(Command::RuleEntity(self.entered.entity)).await else {
            unreachable!("runner must remain in the zone");
        };
        let Some(Value::List(position)) = view.field("position") else {
            unreachable!("runner must have a position");
        };
        assert_eq!(
            position[0].as_real(),
            Some(f64::from(x + (step * f64::from(reports)) as f32))
        );
        None
    }
}

#[tokio::test]
async fn sks_057_wld_010_wld_013_external_speed_cast_over_tls() {
    let Some(root) = env::var_os("CS_SPEED_CAST_RELEASE") else {
        eprintln!("SKIPPED: set CS_SPEED_CAST_RELEASE and CS_SPEED_CAST_SKILL");
        return;
    };
    let skill_id: u32 = env::var("CS_SPEED_CAST_SKILL").unwrap().parse().unwrap();
    let synthetic = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, tls) = fixture(&synthetic);
    profile_release(&mut config.content, Path::new(&root));
    config.manual_zone_ticks_for_test = true;
    config.limits.rate_movement_burst = 1024;
    config.limits.rate_other_burst = 1024;
    let server = Server::start(config).await.unwrap();
    let content = server.content();
    let tables = &content.server_data.skills;
    let skill = tables.skills.as_ref().unwrap().get(skill_id).unwrap();
    let effect = tables
        .effects
        .as_ref()
        .unwrap()
        .for_skill(skill_id)
        .find(|effect| effect.mods().any(|modifier| modifier.value == "move_speed"))
        .expect("skill must define a movement speed effect");
    assert_eq!(effect.kind, cs_server::data::skills::EffectKind::Status);
    let status_id = u16::try_from(effect.status.unwrap()).unwrap();
    let status = tables.status(status_id).unwrap();
    let speed_stat = content.tables["stats"]
        .rows()
        .find_map(|row| match (row.get("key"), row.key()) {
            (Some(Cell::Str("move_speed")), KeyRef::U32(id)) => u16::try_from(id).ok(),
            _ => None,
        })
        .unwrap();
    let boost = effect
        .mods()
        .find(|modifier| modifier.value == "move_speed")
        .unwrap()
        .percent;
    eprintln!(
        "skill={skill_id} effect_order={} kind={:?} status={status_id} modifier=move_speed modifier_field=percent stat={speed_stat}",
        effect.order, effect.kind
    );

    let creation = &content.profile.front_data().creation;
    let (race, class, nation, base_stats) = creation
        .race_ids()
        .into_iter()
        .find_map(|race| {
            let class = creation.default_class(race)?;
            if !skill.classes.is_empty() && !skill.classes.iter().any(|id| u32::from(id) == class) {
                return None;
            }
            let Cell::UInt(nation) = creation.table("races")?.get(race)?.get("nation")? else {
                return None;
            };
            Some((
                u16::try_from(race).ok()?,
                u16::try_from(class).ok()?,
                u8::try_from(nation).ok()?,
                creation.creation(race, class)?.base,
            ))
        })
        .expect("skill must be learnable by a starting class");
    let mut stat_ids: Vec<_> = creation
        .table("creation_stats")
        .unwrap()
        .rows()
        .filter_map(|row| match (row.get("order"), row.key()) {
            (Some(Cell::UInt(order)), KeyRef::U32(id)) => Some((order, u16::try_from(id).ok()?)),
            _ => None,
        })
        .collect();
    stat_ids.sort_unstable();
    let (&zone, hosted) = content
        .hosted_zones
        .iter()
        .find(|(zone, _)| skill.zones.is_empty() || skill.zones.iter().any(|id| id == **zone))
        .unwrap();
    let store = server.storage();
    let name = "SpeedProbe";
    let hash = cs_storage::password::hash(PASSWORD, &server.config().login.password_hash).unwrap();
    let account = store.create_account(name, hash).unwrap().await.unwrap();
    let character = store
        .create_character(NewCharacter {
            account_id: account.id,
            world: WORLD,
            slot: 0,
            name: name.into(),
            nation,
            race,
            class,
            appearance: vec![],
            state: CharacterState {
                zone,
                position: hosted.data.start.position,
                stats: stat_ids
                    .into_iter()
                    .zip(base_stats)
                    .map(|((_, id), value)| cs_storage::StatValue { id, value })
                    .collect(),
                level: skill.required.max(1),
                hp: u32::MAX,
                mp: u32::MAX,
                ..CharacterState::default()
            },
        })
        .unwrap()
        .await
        .unwrap();
    let mut bot = profile_world(&server, &tls, name).await;
    let entered = bot.select_character(character.id.0).await.unwrap();
    bot.zone_ready(zone).await.unwrap();
    let entity = entered.entity;
    let hz = f64::from(entered.tick_rate);
    let mut player = Player {
        server: &server,
        bot,
        entered,
        character: character.id,
    };
    let speed = |stats: &[StatValue]| {
        stats
            .iter()
            .find(|value| value.id == speed_stat)
            .map(|value| value.value)
    };
    let baseline = speed(&player.entered.self_state.stats).expect("move speed in CharState");
    let number = |key, fallback| content.profile.float(key).unwrap_or(fallback);
    let run = number("move.run_speed", 4.5) * f64::from(baseline) / 100.0;
    let boosted = number("move.run_speed", 4.5) * f64::from(boost) / 100.0;
    let report_ticks = (number("move.report_interval", 0.1) * hz).round().max(1.0) as u64;
    let report_seconds = report_ticks as f64 / hz;
    let tolerance = number("move.tolerance", 1.2);
    let slack = number("move.slack", 0.5);
    let window = number("move.window", 3.0);
    let window_tolerance = number("move.window_tolerance", 1.1);
    let jitter = number("move.window_jitter", 0.25);
    assert!(window > 0.0);

    // Isolate WLD-010: this first step exceeds its unbuffed bound but fits the unbuffed WLD-013 jitter allowance.
    let single_ticks = report_ticks * 2;
    let single_time = single_ticks as f64 / hz;
    let base_bound = run * single_time * tolerance + slack;
    let max_step = (boosted * single_time * tolerance + slack)
        .min(run * (single_time * window_tolerance + jitter) + slack);
    assert!(
        max_step > base_bound,
        "the first report must distinguish the per-input bounds"
    );
    let single_step = (base_bound + max_step) / 2.0;
    assert_eq!(player.run(single_ticks, single_step, 1).await, Some(1));

    // Isolate WLD-013: each step fits the unbuffed per-input bound, even without carry.
    let sustained_min = run * report_seconds * window_tolerance;
    let sustained_max = (boosted * report_seconds).min(run * report_seconds * tolerance + slack);
    assert!(
        sustained_max > sustained_min,
        "the reported pace must distinguish the sustained bounds"
    );
    let sustained_step = (sustained_min + sustained_max) / 2.0;
    let reports = (window / report_seconds).ceil() as u16 + 1;
    assert!(matches!(player.run(report_ticks, sustained_step, reports).await, Some(seq) if seq > 1));

    assert!(matches!(
        player.command(Command::Protect(entity, false)).await,
        Reply::Applied
    ));
    player
        .bot
        .skill_cast(SkillCast {
            seq: 1,
            skill: skill_id,
            target: None,
            point: None,
            power: None,
            status: None,
            familiar: None,
        })
        .unwrap();
    let messages = player.drain().await;
    let fire = messages.iter().position(|message| matches!(message, ServerMessage::SkillFire(fire) if fire.skill == skill_id && fire.seq == Some(1) && fire.landing == 0.0)).expect("the owner's cast must fire");
    let landing = messages.iter().position(|message| matches!(message, ServerMessage::SkillEffect(landing) if landing.skill == skill_id && landing.entries.iter().any(|hit| hit.target == entity && hit.result == SkillHitResult::Hit))).expect("the cast must land on the caster");
    let applied = messages.iter().position(|message| matches!(message, ServerMessage::StatusUpdate(update) if update.set.iter().any(|entry| entry.status == status_id && entry.skill == Some(skill_id)))).expect("the owner must receive the status");
    let stats = messages.iter().position(|message| matches!(message, ServerMessage::SelfStats(stats) if speed(&stats.stats) == Some(i32::from(boost)))).expect("the owner must receive the movement multiplier");
    assert!(fire < landing && landing < applied && applied < stats);
    assert!(!messages.iter().any(|message| matches!(
        message,
        ServerMessage::SkillFailed(_) | ServerMessage::SkillInterrupted(_)
    )));
    eprintln!("class={class} SkillFire -> SkillEffect Hit -> StatusUpdate -> SelfStats move_speed increased");

    assert_eq!(player.run(single_ticks, single_step, 1).await, None);
    assert_eq!(player.run(report_ticks, sustained_step, reports).await, None);
    assert_eq!(
        player.run(report_ticks, boosted * report_seconds, reports).await,
        None
    );
    eprintln!("WLD-010 and WLD-013 accepted the buffed runs and corrected the unbuffed controls");

    let instance = messages
        .iter()
        .find_map(|message| match message {
            ServerMessage::StatusUpdate(update) => update
                .set
                .iter()
                .find(|entry| entry.status == status_id && entry.skill == Some(skill_id)),
            _ => None,
        })
        .unwrap()
        .instance;
    assert_ne!(
        status.cancellable,
        cs_server::data::skills::StatusCancellable::Never
    );
    player.bot.status_cancel(instance).unwrap();
    let removal = player.drain().await;
    assert!(removal.iter().any(
        |message| matches!(message, ServerMessage::StatusUpdate(update) if update.removed.contains(&instance))
    ));
    assert!(removal.iter().any(
        |message| matches!(message, ServerMessage::SelfStats(stats) if speed(&stats.stats) == Some(baseline))
    ));
    eprintln!("StatusUpdate removed the instance and SelfStats restored baseline move_speed");
    server.shutdown().await.unwrap();
}
