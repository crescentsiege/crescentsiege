use cs_script::{Value as V, View};
use cs_storage::{WarCount, WarInstance, WarPhase, WarReward, WarRewardItem, WarTally};

use crate::m8_exit::rules::Rules;

use super::*;
use scenario::{Action, Section, War, number, records, rows, text};

pub(super) async fn stored(realm: &Realm) -> cs_storage::StoredWars {
    realm.server.storage().stored_wars(WORLD).unwrap().await.unwrap()
}

pub(super) async fn wait_war(realm: &Realm, id: u16, matches: impl Fn(&WarInstance) -> bool) -> WarInstance {
    timeout(WAIT, async {
        loop {
            if let Some(row) = stored(realm)
                .await
                .instances
                .into_iter()
                .find(|row| row.war == id && matches(row))
            {
                break row;
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("war {id} did not reach expected durable state"))
}

async fn party(realm: &Realm, a: &mut Bot, b: &mut Bot) {
    a.peer
        .bot
        .party_invite(p::PartyInvite {
            name: b.peer.player.name.clone(),
        })
        .unwrap();
    let invite = tokio::select! {
        refusal = a.peer.until("party invite refusal", |msg| matches!(msg, S::PartyRefused(_))) => {
            let S::PartyRefused(refusal) = refusal else { unreachable!() };
            panic!("party invitation refused ({:?})", refusal.code);
        }
        invite = realm.receive(b, "party invite", |msg| matches!(msg, S::PartyInvited(_))) => {
            let S::PartyInvited(invite) = invite else { unreachable!() };
            invite
        }
    };
    b.peer
        .bot
        .party_answer(p::PartyAnswer {
            from: invite.from,
            accept: true,
            blocked: false,
        })
        .unwrap();
    for bot in [a, b] {
        realm
            .receive(bot, "party accepted", |msg| matches!(msg, S::PartyInfo(_)))
            .await;
    }
}

fn tally(tally: WarTally) -> V {
    V::record([
        ("kills", V::Int(tally.kills.into())),
        ("deaths", V::Int(tally.deaths.into())),
        ("points", V::Int(tally.points)),
        ("seconds", V::Int(tally.seconds.into())),
    ])
}

fn award(value: &V, field: &str) -> i64 {
    value.field(field).and_then(|value| value.as_int()).unwrap_or(0)
}

struct Balances {
    points: i64,
    monthly: i64,
    money: u64,
}

impl Balances {
    fn from(state: &CharacterState) -> Self {
        Self {
            points: state.standing.points,
            monthly: state.standing.points_month,
            money: state.money,
        }
    }

    fn check(&self, state: &CharacterState, bot: &Bot) {
        assert_eq!(
            (state.standing.points, state.standing.points_month, state.money),
            (self.points, self.monthly, self.money),
            "war balance mismatch for {}",
            bot.peer.player.name
        );
    }

    fn apply(&mut self, realm: &Realm, is_points: bool, delta: i64) {
        let profile = &realm.content().profile;
        if is_points {
            let min = profile.int("points.min").unwrap();
            let max = profile.int("points.max").unwrap();
            self.points = self.points.saturating_add(delta).clamp(min, max);
            self.monthly = self.monthly.saturating_add(delta).clamp(min, max);
        } else {
            let max = u64::try_from(profile.int("inventory.money_max").unwrap()).unwrap();
            self.money = self.money.saturating_add_signed(delta).min(max);
        }
    }
}

async fn entity_view(realm: &Realm, bot: &Bot) -> V {
    let Reply::RuleEntity(view) = realm.command(bot.zone, Cmd::RuleEntity(bot.entity)).await else {
        unreachable!()
    };
    view
}

fn check_kill_view(context: &V, attacker: &Bot, victim: &Bot, war: u16, partied: bool) {
    let player = |key| {
        context
            .field(key)
            .unwrap()
            .field("character_id")
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(player("killer"), attacker.peer.player.id.0.to_string());
    assert_eq!(player("victim"), victim.peer.player.id.0.to_string());
    assert_eq!(
        context.field("war").unwrap().field("id"),
        Some(V::Int(war.into()))
    );
    assert_eq!(
        context.field("party") != Some(V::Nil),
        partied,
        "kill rule party view"
    );
}

async fn fight(
    realm: &Realm,
    guide: &mut Bot,
    bots: &mut [Bot],
    balances: &mut [Balances],
    rules: &Rules,
    war: &War,
    muster: [[f32; 2]; 2],
) {
    let zone = realm.scenario.zone.unwrap();
    let watchers: Vec<_> = ["kill_points", "kill_money"]
        .into_iter()
        .filter(|rule| rules.is_scripted(rule))
        .collect();
    realm
        .command(
            zone,
            Cmd::WatchRuleInputs(watchers.iter().map(ToString::to_string).collect()),
        )
        .await;
    let ids: Vec<_> = bots.iter().map(|bot| bot.peer.player.id.0).collect();
    let (attackers, defenders) = bots.split_at_mut(4);
    let (first, rest) = attackers.split_at_mut(1);
    party(realm, &mut first[0], &mut rest[0]).await;
    // The second chief dies last. WAR-034 returns a killed commander to their old duty immediately.
    for (killer, enemy) in [1, 2, 3, 0].into_iter().enumerate() {
        let attacker = &mut attackers[killer];
        let victim = &mut defenders[enemy];
        realm.place(guide, victim, zone, muster[0]).await;
        realm.unprotect(attacker).await;
        realm.unprotect(victim).await;
        realm.kill(attacker, victim.entity, true).await;
        let row = wait_war(realm, war.id, |row| {
            row.counts
                .get(&realm.scenario.nations[0])
                .is_some_and(|count| count.kills >= (killer + 1) as u32)
        })
        .await;
        assert_eq!(
            row.counts[&realm.scenario.nations[0]],
            WarCount {
                kills: (killer + 1) as u32,
                dead: 0
            }
        );
        assert_eq!(
            row.counts[&realm.scenario.nations[1]],
            WarCount {
                kills: 0,
                dead: (killer + 1) as u32
            }
        );
        assert_eq!(row.tallies[&attacker.peer.player.id].kills, 1);
        assert_eq!(row.tallies[&victim.peer.player.id].deaths, 1);
        let Reply::RuleInputs(calls) = realm.command(zone, Cmd::TakeRuleInputs).await else {
            unreachable!()
        };
        for rule in &watchers {
            let [args] = calls[*rule].as_slice() else {
                panic!("expected one {rule} call per death")
            };
            check_kill_view(&args[0], attacker, victim, war.id, killer < 2);
            let V::List(grants) = rules.evaluate(rule, args) else {
                panic!("invalid {rule} result")
            };
            for grant in grants {
                let id: u64 = grant.field("player").unwrap().as_str().unwrap().parse().unwrap();
                let index = ids
                    .iter()
                    .position(|&candidate| candidate == id)
                    .expect("kill rule selected a character outside the roster");
                balances[index].apply(realm, *rule == "kill_points", award(&grant, "amount"));
            }
        }
    }
    for (bot, balance) in bots.iter().zip(balances.iter()) {
        balance.check(&realm.state(bot).await, bot);
    }
    realm.leave_battlefield(guide).await;
}

struct RewardOracle<'a> {
    rules: &'a Rules,
    before: BTreeMap<CharId, V>,
    tallies: BTreeMap<CharId, WarTally>,
    time: i64,
}

impl RewardOracle<'_> {
    async fn check(
        &self,
        realm: &Realm,
        war: &War,
        row: &WarInstance,
        bots: &[Bot],
        guide: &Bot,
        balances: &mut [Balances],
    ) {
        let mut grants = Vec::new();
        let reward_step = war.closing.iter().any(|step| step.action == "rewards");
        for bot in bots.iter().chain(std::iter::once(guide)) {
            let id = bot.peer.player.id;
            let mut total = row.tallies.get(&id).copied();
            if let Some(tally) = &mut total {
                // The durable final tally adds the reward points. The rule saw the kill points only.
                tally.points = self.tallies.get(&id).map_or(0, |saved| saved.points);
            }
            let eligible = total.map_or(war.reward_online, |tally| tally.seconds >= war.reward_min_seconds);
            if !reward_step || !eligible || !self.rules.is_scripted("war_reward") {
                continue;
            }
            let V::View(view) = &self.before[&id] else {
                unreachable!()
            };
            let player = V::View(View::new(
                view.fields()
                    .map(|(key, value)| (key, value.clone()))
                    .chain([("online", V::Bool(true))]),
            ));
            let war_view = V::View(View::new([
                ("id", V::Int(war.id.into())),
                ("state", V::enum_name("closing")),
                ("seconds_open", V::Int(self.time - row.opened)),
                (
                    "winner",
                    row.winner.map_or(V::Nil, |winner| V::Int(winner.into())),
                ),
            ]));
            let outcome = match row.winner {
                Some(nation) if nation == bot.peer.player.nation => "won",
                Some(_) => "lost",
                None => "draw",
            };
            let kind = row.progress.decided_by.as_deref().map_or(V::Nil, V::enum_name);
            let value = self.rules.evaluate(
                "war_reward",
                &[
                    war_view,
                    player,
                    V::enum_name(outcome),
                    kind,
                    tally(total.unwrap_or_default()),
                ],
            );
            if value == V::Nil {
                continue;
            }
            let V::List(items) = value.field("items").expect("war reward has an items field") else {
                panic!("war reward items are not a list")
            };
            let items: Vec<_> = items
                .iter()
                .map(|item| WarRewardItem {
                    item: award(item, "item").try_into().unwrap(),
                    count: award(item, "count").try_into().unwrap(),
                    unless_held: item.field("unless_held").unwrap().as_bool().unwrap(),
                })
                .collect();
            let points: i32 = award(&value, "points").try_into().unwrap();
            let money = award(&value, "money");
            if points != 0 || money != 0 || !items.is_empty() {
                grants.push(WarReward {
                    character: id,
                    nation: bot.peer.player.nation,
                    points,
                    money,
                    items,
                });
            }
        }
        grants.sort_unstable_by_key(|grant| grant.character);
        let stored = row.progress.reward_snapshot.as_deref().unwrap_or_default();
        assert!(grants == stored, "war {} rule reward snapshot differs", war.id);
        for (bot, balance) in bots.iter().zip(balances.iter_mut()) {
            if let Some(reward) = grants
                .iter()
                .find(|reward| reward.character == bot.peer.player.id)
            {
                balance.apply(realm, true, i64::from(reward.points));
                balance.apply(realm, false, reward.money);
            }
            balance.check(&realm.state(bot).await, bot);
        }
    }
}

fn target_timer(war: &War, zone: ZoneId) -> Option<&scenario::Timer> {
    war.timer.as_ref().filter(|timer| {
        if timer.zones.is_empty() {
            war.zones.contains(&zone)
        } else {
            timer.zones.contains(&zone)
        }
    })
}

fn expected_notice(
    expected: &mut Vec<S>,
    realm: &Realm,
    war: &War,
    key: &str,
    literal: bool,
    args: Vec<String>,
) {
    let entry = war.notices.get(key);
    if entry.is_none() && !literal {
        return;
    }
    let default = realm.content().profile.str("war.notice_kind").unwrap();
    let name = if str012() {
        format!("@{}", war.name)
    } else {
        war.name.clone()
    };
    expected.push(S::Notice(p::Notice {
        kind: entry.map_or(default, |notice| notice.kind(default)).to_owned(),
        text: Some(entry.map_or(key, scenario::Notice::text).to_owned()),
        args: std::iter::once(name).chain(args).collect(),
        literal: None,
        from: None,
    }));
}

// Removed once the worktree has merged D1's STR-012 implementation.
fn str012() -> bool {
    std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/notice_args.rs")).is_file()
}

pub(super) fn nation_arg(realm: &Realm, nation: u8) -> String {
    rows(realm.content(), "nations")
        .find(|row| number(*row, "id") == Some(nation))
        .and_then(|row| text(row, "name"))
        .map_or_else(
            || nation.to_string(),
            |key| {
                if str012() {
                    format!("@{key}")
                } else {
                    key.to_owned()
                }
            },
        )
}

fn commander_entry(content: &ContentBundle, side: usize) -> String {
    use cs_formats::strings::{DEFAULT_LANGUAGE, asset_path, read};

    let format = (|| {
        let key = content.profile.str("war.commander_entry")?;
        let (namespace, _) = key.split_once('.')?;
        let language = content
            .profile
            .str("strings.default_language")
            .unwrap_or(DEFAULT_LANGUAGE);
        let path = asset_path(language, namespace).ok()?;
        let bytes = content.resolver.read(&path.parse().ok()?).ok()?;
        read(bytes, &path).ok()?.get(key).map(str::to_owned)
    })()
    .unwrap_or_else(|| "{clan} {name}".to_owned());
    format
        .replace("{clan}", CLANS[side])
        .replace("{name}", NAMES[4 * side])
}

fn check_wire(
    realm: &Realm,
    war: &War,
    row: &WarInstance,
    bot: &Bot,
    start_zone: ZoneId,
    zone: ZoneId,
    side: usize,
) {
    let mut expected = Vec::new();
    let state = |state, seconds, winner, last_winner| {
        S::WarState(p::WarState {
            war: war.id,
            state,
            zones: war.zones.clone(),
            seconds,
            winner,
            last_winner,
        })
    };
    expected.push(state(p::WarPhase::Open, Some(600), None, None));
    expected_notice(&mut expected, realm, war, "opened", false, vec![]);
    for timer in [target_timer(war, start_zone), target_timer(war, zone)]
        .into_iter()
        .flatten()
    {
        expected.push(S::Timer(p::Timer {
            kind: timer.kind,
            slot: timer.slot,
            seconds: Some(600),
            value: None,
        }));
    }
    let nation = bot.peer.player.nation;
    if war.commanders > 0 {
        let entry = commander_entry(realm.content(), side);
        expected_notice(
            &mut expected,
            realm,
            war,
            "commanders",
            false,
            vec![nation_arg(realm, nation), entry],
        );
        if side == 1 {
            expected_notice(
                &mut expected,
                realm,
                war,
                "commander_killed",
                false,
                vec![
                    nation_arg(realm, nation),
                    CLANS[side].into(),
                    NAMES[4 * side].into(),
                ],
            );
        }
    }
    let close = row.closing_started.unwrap();
    let end = war.closing.last().map_or(0, |step| u32::from(step.at));
    expected.push(state(p::WarPhase::Closing, Some(end), None, None));
    if let Some(timer) = target_timer(war, zone) {
        expected.push(S::Timer(p::Timer {
            kind: 0,
            slot: timer.slot,
            seconds: None,
            value: None,
        }));
    }
    let mut banished = false;
    for step in &war.closing {
        match step.action.as_str() {
            "announce" | "announce_zone" if step.action == "announce" || !banished => {
                if let Some(text) = &step.text {
                    expected_notice(&mut expected, realm, war, text, true, vec![]);
                }
            }
            "announce_result" => {
                if let Some(winner) = row.winner {
                    let count = row.counts[&nation];
                    expected_notice(
                        &mut expected,
                        realm,
                        war,
                        if winner == nation { "won" } else { "lost" },
                        false,
                        vec![
                            nation_arg(realm, nation),
                            nation_arg(realm, realm.scenario.nations[1 - side]),
                            count.kills.to_string(),
                            count.dead.to_string(),
                        ],
                    );
                } else {
                    expected_notice(&mut expected, realm, war, "no_winner", false, vec![]);
                }
            }
            "banish" => banished = true,
            _ => {}
        }
    }
    expected.push(state(p::WarPhase::Closed, None, row.winner, row.winner));
    assert!(close >= row.opened, "war clock order");
    let expected_keys: std::collections::BTreeSet<_> = expected
        .iter()
        .filter_map(|msg| {
            if let S::Notice(notice) = msg {
                notice.text.as_deref()
            } else {
                None
            }
        })
        .collect();
    let actual: Vec<_> = bot
        .peer
        .trace
        .iter()
        .filter(|msg| match msg {
            S::WarState(state) => state.war == war.id,
            S::Timer(_) => true,
            S::Notice(notice) => notice
                .text
                .as_deref()
                .is_some_and(|key| expected_keys.contains(key)),
            _ => false,
        })
        .collect();
    assert_eq!(
        actual.len(),
        expected.len(),
        "war {} phase packet count for {} (IDs {:?})",
        war.id,
        bot.peer.player.name,
        actual.iter().map(|msg| msg.id()).collect::<Vec<_>>()
    );
    for (index, (actual, expected)) in actual.into_iter().zip(expected).enumerate() {
        if let (S::Notice(actual), S::Notice(expected)) = (actual, &expected) {
            let args: Vec<_> = actual
                .args
                .iter()
                .zip(&expected.args)
                .enumerate()
                .filter_map(|(arg, (left, right))| (left != right).then_some(arg))
                .collect();
            assert!(
                actual == expected,
                "war {} notice packet {index} peer {}: text equal {}, kind equal {}, arg counts {} and {}, differing argument indexes {args:?}",
                war.id,
                bot.peer.player.id.0,
                actual.text == expected.text,
                actual.kind == expected.kind,
                actual.args.len(),
                expected.args.len()
            );
        } else {
            assert!(
                actual == &expected,
                "war {} packet {index} IDs {} and {} for peer {}",
                war.id,
                actual.id(),
                expected.id(),
                bot.peer.player.id.0
            );
        }
    }
}

async fn board(realm: &Realm, guide: &mut Bot, bot: &mut Bot, war: &War) {
    let env = realm.scenario.env;
    let action = Action {
        name: "board",
        arg: None,
        through: None,
    };
    let Some(npc) = scenario::npc(
        realm.content(),
        action,
        env.get("BAILIFF"),
        |_| true,
        env.point("BAILIFF_XYZ"),
        Some(realm.scenario.start[0]),
    ) else {
        skip(
            realm.label,
            "war board",
            format_args!("no NPC template offers board for war {}", war.id),
        );
        return;
    };
    let results = stored(realm).await.board_results;
    let result = &results[&war.id][0];
    let sections: Vec<Section> = records(realm.content(), "board.sections");
    let (_, S::Board(board)) = realm
        .interact(guide, bot, &npc, "war board", |msg| matches!(msg, S::Board(_)))
        .await
    else {
        unreachable!()
    };
    let mut checked = Vec::new();
    for (kind, entries) in [("war_heroes", &result.heroes), ("war_kills", &result.kills)] {
        if let Some(section) = sections
            .iter()
            .find(|section| section.source == format!("{kind}:{}", war.id))
        {
            let actual = board
                .sections
                .iter()
                .find(|r| r.section == section.section)
                .expect("board section missing");
            let expected: Vec<_> = entries
                .get(&bot.peer.player.nation)
                .into_iter()
                .flatten()
                .take(section.rows)
                .map(|entry| (entry.name.as_str(), Some(entry.value)))
                .collect();
            let actual: Vec<_> = actual
                .rows
                .iter()
                .map(|row| (row.name.as_str(), row.value))
                .collect();
            assert!(
                actual == expected,
                "war {} board section {} entries",
                war.id,
                section.section
            );
            checked.push(section.section);
        } else {
            skip(
                realm.label,
                "war board section",
                format_args!("no {kind} source for war {}", war.id),
            );
        }
    }
    assert!(
        env.list::<u8>("BOARD_SECTIONS")
            .is_none_or(|wanted| wanted == checked),
        "board section IDs"
    );
    println!(
        "T-WAR-16 {} board NPC template {}, sections {:?}",
        realm.label, npc.template, checked
    );
}

pub(super) async fn run(realm: &Realm, guide: &mut Bot, bots: &mut [Bot], clans: [u32; 2]) -> bool {
    let Some(war) = &realm.scenario.war else {
        skip(realm.label, "war", "no nation war");
        return false;
    };
    let env = realm.scenario.env;
    let zone = realm.scenario.zone.unwrap();
    let [x, _, z] = realm.content().hosted_zones[&zone].data.start.position;
    let muster: [[f32; 2]; 2] = env.points("MUSTER_XZ").map_or([[x, z]; 2], |points| {
        points.try_into().expect("expected two muster points")
    });
    let mut balances = Vec::new();
    for bot in bots.iter() {
        balances.push(Balances::from(&realm.state(bot).await));
    }
    let rules = Rules::load(realm.content());
    let command = |op| format!("war {op} {}", war.id);
    guide.peer.gm(&format!("{} 10", command("open"))).await;
    wait_war(realm, war.id, |row| row.state == WarPhase::Open).await;
    let clan_service = realm.server.clans(WORLD).unwrap();
    let duty = |bot: &Bot| clan_service.membership(bot.peer.player.id).unwrap().duty;
    let previous = [duty(&bots[0]), duty(&bots[4])];
    for (i, bot) in bots.iter_mut().enumerate() {
        realm.place(guide, bot, zone, muster[i / 4]).await;
    }
    if war.commanders != 0 {
        guide.peer.gm(&command("commanders")).await;
        for index in [0, 4] {
            assert_eq!(
                duty(&bots[index]),
                realm.scenario.duty,
                "chief in clan {}",
                clans[index / 4]
            );
        }
    }

    fight(realm, guide, bots, &mut balances, &rules, war, muster).await;
    println!("T-WAR-16 {} war {} combat passed", realm.label, war.id);
    if war.commanders != 0 {
        let fallen = &mut bots[4];
        let id = fallen.peer.player.id;
        wait_war(realm, war.id, |row| {
            row.state == WarPhase::Open && !row.progress.commanders.contains_key(&id)
        })
        .await;
        assert_eq!(duty(fallen), previous[1], "WAR-034 fallen commander duty");
        if let Some(notice) = war.notices.get("commander_killed") {
            fallen
                .peer
                .until(
                    "fallen commander notice",
                    |msg| matches!(msg, S::Notice(row) if row.text.as_deref() == Some(notice.text())),
                )
                .await;
            if realm.label == "synthetic" {
                let trace = &fallen.peer.trace;
                let death = trace
                    .iter()
                    .rposition(|msg| matches!(msg, S::Death(row) if row.id == fallen.entity))
                    .expect("fallen commander's death packet");
                assert!(
                    trace[death + 1..].iter().any(
                        |msg| matches!(msg, S::InventoryUpdate(row) if row.reason == p::InventoryReason::War)
                    ),
                    "fallen commander must receive the kill award before the notice"
                );
            }
        }
        assert_eq!(duty(&bots[0]), realm.scenario.duty, "surviving commander duty");
    }
    if war.reward_min_seconds > 0 {
        // Participation runs on Tokio's monotonic clock. Refresh the bot transports between
        // advances so their normal idle deadlines also work during the simulated interval.
        let mut remaining = u64::from(war.reward_min_seconds) + 1;
        while remaining > 0 {
            let interval = remaining.min(10);
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(interval)).await;
            tokio::time::resume();
            for bot in bots.iter_mut().chain(std::iter::once(&mut *guide)) {
                bot.peer.finish_stream().await;
            }
            remaining -= interval;
        }
    }
    let close = i64::from(war.reward_min_seconds).saturating_add(2).min(590);
    realm.clock.set(close);
    let mut rewards = RewardOracle {
        rules: &rules,
        before: BTreeMap::new(),
        tallies: wait_war(realm, war.id, |row| row.state == WarPhase::Open)
            .await
            .tallies,
        time: close,
    };
    for bot in bots.iter().chain(std::iter::once(&*guide)) {
        rewards
            .before
            .insert(bot.peer.player.id, entity_view(realm, bot).await);
    }
    guide.peer.gm(&command("close")).await;
    for (index, step) in war.closing.iter().enumerate() {
        if index > 0 && war.closing[index - 1].at == step.at {
            continue;
        }
        let time = close + i64::from(step.at);
        let group: Vec<_> = war.closing[index..]
            .iter()
            .take_while(|other| other.at == step.at)
            .collect();
        realm.clock.set(time);
        if let Some(banish) = group.iter().position(|step| step.action == "banish") {
            let before_rewards = war
                .closing
                .iter()
                .position(|step| step.action == "rewards")
                .is_some_and(|reward| index + banish < reward);
            for bot in bots.iter_mut() {
                let nation = bot.peer.player.nation;
                let message = bot
                    .peer
                    .until("war banishment", |msg| matches!(msg, S::ZoneChange(_)))
                    .await;
                let S::ZoneChange(change) = message else {
                    unreachable!()
                };
                bot.zone = change.zone;
                bot.position = change.position;
                assert!(
                    rows(realm.content(), "nation_homes").any(|row| {
                        if number(row, "nation") != Some(nation) || number(row, "zone") != Some(change.zone) {
                            return false;
                        }
                        scenario::contains_xz(row, [change.position[0], change.position[2]])
                    }),
                    "nation {nation} banishment in zone {} is outside nation_homes",
                    change.zone
                );
                if let Some(homes) = env.list::<ZoneId>("HOME_ZONES") {
                    assert_eq!(
                        change.zone,
                        homes[usize::from(nation != realm.scenario.nations[0])]
                    );
                }
                bot.peer.ready(change.zone).await;
                if before_rewards {
                    // WAR-062 samples the character after any preceding demotion and banishment.
                    let id = bot.peer.player.id;
                    let V::View(after) = entity_view(realm, bot).await else {
                        unreachable!()
                    };
                    let previous = &rewards.before[&id];
                    let pre_award = [
                        "points",
                        "points_month",
                        "national_points",
                        "national_points_month",
                        "money",
                    ];
                    rewards.before.insert(
                        id,
                        V::View(View::new(after.fields().map(|(key, value)| {
                            let value = if pre_award.contains(&key) {
                                previous.field(key).unwrap_or_else(|| value.clone())
                            } else {
                                value.clone()
                            };
                            (key, value)
                        }))),
                    );
                }
            }
        }
        wait_war(realm, war.id, |row| {
            usize::from(row.next_step) >= index + group.len()
        })
        .await;
        if war.commanders != 0 {
            let demoted = war.closing[..index + group.len()]
                .iter()
                .any(|step| matches!(step.action.as_str(), "demote" | "end"));
            assert_eq!(
                duty(&bots[0]),
                if demoted { previous[0] } else { realm.scenario.duty },
                "commander duty after closing step {index}"
            );
        }
        if group.iter().any(|step| step.action == "rewards") {
            rewards.time = time;
        }
    }
    let row = wait_war(realm, war.id, |row| row.state == WarPhase::Closed).await;
    for (index, bot) in bots.iter_mut().enumerate() {
        bot.peer.until("war closed", |msg| matches!(msg, S::WarState(state) if state.war == war.id && state.state == p::WarPhase::Closed)).await;
        check_wire(
            realm,
            war,
            &row,
            bot,
            realm.scenario.start[index / 4],
            zone,
            index / 4,
        );
    }
    rewards.check(realm, war, &row, bots, guide, &mut balances).await;
    for (side, nation) in realm.scenario.nations.into_iter().enumerate() {
        let expected = if side == 0 {
            WarCount { kills: 4, dead: 0 }
        } else {
            WarCount { kills: 0, dead: 4 }
        };
        assert_eq!(
            row.counts[&nation], expected,
            "closed war {} counts for nation {nation}",
            war.id
        );
    }
    let history = stored(realm).await;
    assert_eq!(history.last_winners[&war.id], row.winner);
    assert_eq!(
        history.board_results[&war.id].len(),
        1,
        "one committed war result"
    );
    board(realm, guide, &mut bots[0], war).await;
    println!("T-WAR-16 {} war {} passed", realm.label, war.id);
    true
}
