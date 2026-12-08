use super::*;
use cs_server::data::skills::{Affects, Aim, Caster, EffectKind};
use toml::Value;

#[derive(Clone, Copy)]
struct FortuneNpc {
    zone: ZoneId,
    template: u32,
    menu: Option<(u16, u8)>,
    menu_refusal: bool,
}

struct Setup {
    npc: FortuneNpc,
    open_skill: u32,
    list: u32,
    choice: u32,
    form_skill: u32,
    form: u32,
    level: u16,
    requirements: BTreeMap<u32, u32>,
    initial_form: Option<InitialForm>,
    blank: u32,
    sealed: u32,
    reserve_item: u32,
    inputs: Inputs,
}

fn opens_fortune(event: &cs_formats::events::EventSet, id: u32) -> bool {
    event.events.iter().any(|event| {
        event.id == id
            && event.actions.iter().any(|action| {
                action.get("op").and_then(Value::as_str) == Some("open")
                    && action.get("window").and_then(Value::as_str) == Some("fortune")
            })
    })
}

fn event_set(content: &ContentBundle, id: &str) -> Option<cs_formats::events::EventSet> {
    let id = id.parse().ok()?;
    let bytes = content.resolver.read(&id).ok()?;
    cs_formats::events::EventSet::from_slice(&bytes).ok()
}

fn fortune_npc(content: &ContentBundle, nation: u8, inputs: Inputs) -> Option<FortuneNpc> {
    let npcs = content.tables.get("npc_combat")?;
    let menus = content.tables.get("npc_menus");
    let global = event_set(content, "events/global.csevt");
    let pilot: Option<u32> = inputs.get("PILOT");
    for zone in inputs.zone(content, nation).map(|id| &content.hosted_zones[&id]) {
        let local = zone.data.events.as_ref().and_then(|id| event_set(content, id));
        let has_open = |id| {
            local
                .as_ref()
                .or(global.as_ref())
                .is_some_and(|set| opens_fortune(set, id))
                || global.as_ref().is_some_and(|set| opens_fortune(set, id))
        };
        for spawn in zone
            .data
            .spawns
            .iter()
            .filter(|spawn| pilot.is_none_or(|id| id == spawn.template))
        {
            let Some(npc) = npcs.get(spawn.template) else {
                continue;
            };
            let mut result = FortuneNpc {
                zone: zone.id,
                template: spawn.template,
                menu: None,
                menu_refusal: false,
            };
            if matches!(npc.get("talk"), Some(Cell::Enum { name: "event", .. }))
                && id(npc, "talk_arg").is_some_and(has_open)
            {
                return Some(result);
            }
            let Some(menu) = id(npc, "menu") else { continue };
            let Some(Cell::List(choices)) = menus
                .and_then(|table| table.get(menu))
                .and_then(|row| row.get("choices"))
            else {
                continue;
            };
            for (index, choice) in choices.iter().enumerate() {
                let fields: BTreeMap<_, _> = choice.record_fields().unwrap().collect();
                let direct = matches!(
                    fields.get("action").copied(),
                    Some(Cell::Enum { name: "fortune", .. })
                );
                let event = match fields.get("action").copied() {
                    Some(Cell::Enum { name: "event", .. }) => match fields.get("arg").copied() {
                        Some(Cell::UInt(id)) => u32::try_from(*id).is_ok_and(has_open),
                        _ => false,
                    },
                    _ => false,
                };
                if direct || event {
                    result.menu_refusal = direct;
                    result.menu = Some((menu.try_into().unwrap(), index.try_into().unwrap()));
                    return Some(result);
                }
            }
        }
    }
    None
}

struct InitialForm {
    zone: ZoneId,
    choice_zone: ZoneId,
    skill: u32,
    form: u32,
    level: u16,
    class: u16,
    aim: Aim,
    page: u8,
    points: u16,
    requirements: BTreeMap<u32, u32>,
}

fn allowed(row: RowRef<'_>, column: &str, value: u64) -> bool {
    !matches!(row.get(column), Some(Cell::List(values))
        if !values.is_empty() && !values.contains(&Cell::UInt(value)))
}

fn required_items(row: RowRef<'_>, cast_item: Option<u32>, items: &mut BTreeMap<u32, u32>) {
    if let Some(item) = cast_item.or_else(|| id(row, "item")) {
        *items.entry(item).or_default() += id(row, "item_count").unwrap();
    }
    if let Some(item) = id(row, "require_item") {
        *items.entry(item).or_default() += 1;
    }
}

fn initial_form(
    content: &ContentBundle,
    opener: RowRef<'_>,
    chosen: RowRef<'_>,
    npc: FortuneNpc,
    nation: u8,
) -> Result<Option<InitialForm>, &'static str> {
    let Some(Cell::List(forms)) = opener.get("forms") else {
        return Ok(None);
    };
    if forms.is_empty() {
        return Ok(None);
    }
    let character = starting_character(
        content,
        npc.zone,
        nation,
        A,
        GmLevel::Player,
        content.hosted_zones[&npc.zone].data.start.position,
    );
    let form_rows = content
        .tables
        .get("forms")
        .ok_or("choice skill needs a form but the form table is absent")?;
    let skills = &content.server_data.skills;
    let effects = skills
        .effects
        .as_ref()
        .ok_or("choice skill needs a form but there are no skill effects")?;
    let affects_self = |affects| {
        matches!(
            affects,
            Affects::SelfOnly | Affects::Friends | Affects::Party | Affects::Clan | Affects::Everyone
        )
    };
    let max_level = content
        .profile
        .int("level.max")
        .filter(|level| *level != 0)
        .or_else(|| {
            rows(content, "levels")
                .last()
                .and_then(|row| number(row, "level"))
                .map(|level| level as i64 + 1)
        })
        .unwrap_or(1);
    let classes = content.tables.get("classes");
    let admitted: Vec<_> = entry_zones(content, nation).collect();
    let form = skills
        .skills
        .as_ref()
        .into_iter()
        .flat_map(|skills| skills.iter())
        .filter_map(|skill| {
            let area = matches!(skill.aim, Aim::Ground | Aim::AroundSelf);
            let effect = effects.for_skill(skill.id).find(|effect| {
                effect.kind == EffectKind::Transform
                    && effect
                        .form
                        .is_some_and(|form| forms.contains(&Cell::UInt(u64::from(form))))
                    && affects_self(effect.affects.unwrap_or(skill.affects))
                    && (!area || effect.radius > 0.0)
            })?;
            let form = effect.form.unwrap();
            if skill.caster != Caster::SelfOnly
                || !skill.forms.is_empty()
                || skill.quest.is_some()
                || matches!(skill.aim, Aim::PartyPick | Aim::OwnStatus)
            {
                return None;
            }
            let can_transfer = effect
                .status
                .and_then(|status| content.tables.get("statuses")?.get(status))
                .is_some_and(|row| {
                    matches!(row.get("ends_on"), Some(Cell::Flags(flags))
                    if !flags.contains("zone_change") && !flags.contains("move"))
                });
            let (zone, choice_zone) = std::iter::once(npc.zone)
                .chain(admitted.iter().copied())
                .filter(|zone| skill.zones.is_empty() || skill.zones.iter().any(|id| id == *zone))
                .find_map(|zone| {
                    let choice_zone = if zone == npc.zone || can_transfer {
                        npc.zone
                    } else {
                        zone
                    };
                    (allowed(opener, "zones", u64::from(choice_zone))
                        && allowed(chosen, "zones", u64::from(choice_zone)))
                    .then_some((zone, choice_zone))
                })?;
            let form_row = form_rows.get(form)?;
            let home = number(form_row, "nation").unwrap_or_default();
            if home != 0 && home != u64::from(nation) {
                return None;
            }
            let compatible = |class: u16| {
                (skill.classes.is_empty() || skill.classes.iter().any(|value| value == class))
                    && allowed(opener, "classes", u64::from(class))
                    && allowed(form_row, "classes", u64::from(class))
            };
            let page = if skill.page == 0 {
                None
            } else {
                Some(skills.page(skill.page)?)
            };
            let class = std::iter::once(character.class)
                .chain(
                    classes
                        .into_iter()
                        .flat_map(|table| table.rows())
                        .filter(|row| {
                            number(*row, "nation").is_none_or(|home| home == 0 || home == u64::from(nation))
                        })
                        .filter_map(|row| id(row, "id")?.try_into().ok()),
                )
                .find(|class| {
                    compatible(*class)
                        && page
                            .as_ref()
                            .is_none_or(|page| page.classes.iter().any(|value| value == *class))
                })?;
            if page
                .as_ref()
                .is_some_and(|page| page.max != 0 && skill.required > page.max)
            {
                return None;
            }
            let level = if page.as_ref().is_none_or(|page| page.cap_level) {
                skill.required.max(1)
            } else {
                1
            };
            if i64::from(level) > max_level {
                return None;
            }
            let mut requirements = BTreeMap::new();
            required_items(skill.columns(), None, &mut requirements);
            Some(InitialForm {
                zone,
                choice_zone,
                skill: skill.id,
                form,
                level,
                class,
                aim: skill.aim,
                page: skill.page,
                points: if skill.page == 0 { 0 } else { skill.required },
                requirements,
            })
        })
        .min_by_key(|setup| {
            (
                setup.choice_zone != npc.zone,
                setup.class != character.class,
                setup.points,
                setup.level,
                setup.skill,
            )
        });
    let form =
        form.ok_or("the choice skill and its prerequisite have no compatible zone or transferable form")?;
    println!(
        "T-IXS-09 initial_zone={} choice_zone={} initial_form={} initial_skill={} initial_class={}",
        form.zone, form.choice_zone, form.form, form.skill, form.class
    );
    Ok(Some(form))
}

fn prepare(
    content: &ContentBundle,
    nation: u8,
    inputs: Inputs,
    overlay: &mut Overlay,
) -> Result<Setup, &'static str> {
    let opener: Option<u32> = inputs.get("CHOICE_SKILL");
    let list_id: Option<u32> = inputs.get("CHOICE_LIST");
    let choice_id: Option<u32> = inputs.get("CHOICE_ROW");
    let form_skill_id: Option<u32> = inputs.get("FORM_SKILL");
    let (open_skill, list, choice) = rows(content, "skill_effects")
        .filter(|row| matches!(row.get("kind"), Some(Cell::Enum { name: "choice", .. })))
        .filter_map(|effect| {
            let skill = id(effect, "skill")?;
            let list = id(effect, "choice_list")?;
            if !opener.is_none_or(|opener| opener == skill) || !list_id.is_none_or(|id| id == list) {
                return None;
            }
            let choice = rows(content, "form_choices").find(|row| {
                id(*row, "list") == Some(list)
                    && id(*row, "skill").is_some_and(|skill| form_skill_id.is_none_or(|id| id == skill))
                    && choice_id.is_none_or(|choice| id(*row, "id") == Some(choice))
            })?;
            Some((skill, list, choice))
        })
        .min_by_key(|(skill, _, _)| *skill)
        .ok_or_else(|| {
            assert!(
                opener.is_none() && list_id.is_none() && choice_id.is_none() && form_skill_id.is_none(),
                "configured CS_M13_EXIT choice is unavailable"
            );
            "no choice skill with a form_choices skill row"
        })?;
    let form_skill = id(choice, "skill").unwrap();
    let expected_form: Option<u32> = inputs.get("FORM");
    let transform = rows(content, "skill_effects")
        .find(|row| {
            id(*row, "skill") == Some(form_skill)
                && expected_form.is_none_or(|form| id(*row, "form") == Some(form))
                && matches!(
                    row.get("kind"),
                    Some(Cell::Enum {
                        name: "transform",
                        ..
                    })
                )
        })
        .ok_or_else(|| {
            assert!(expected_form.is_none(), "CS_M13_EXIT_FORM is unavailable");
            "the selected form choice does not transform"
        })?;
    let form = id(transform, "form").unwrap();
    if let Some(seconds) = inputs.get::<f32>("FORM_S") {
        assert!(
            matches!(transform.get("duration"), Some(Cell::F32(duration)) if duration == seconds),
            "CS_M13_EXIT_FORM_S differs from the form duration"
        );
    }
    if let Some(weights) = inputs.get::<String>("FORTUNE_WEIGHTS") {
        let expected: BTreeMap<u32, (u32, Option<u32>)> = weights
            .split(',')
            .map(|entry| {
                let parts: Vec<_> = entry.split(':').collect();
                let [card, weight, skill] = parts.as_slice() else {
                    panic!("invalid CS_M13_EXIT_FORTUNE_WEIGHTS");
                };
                let card = card
                    .parse()
                    .expect("invalid CS_M13_EXIT_FORTUNE_WEIGHTS fortune ID");
                let weight = weight
                    .parse()
                    .expect("invalid CS_M13_EXIT_FORTUNE_WEIGHTS weight");
                let skill = skill
                    .parse()
                    .expect("invalid CS_M13_EXIT_FORTUNE_WEIGHTS skill ID");
                (card, (weight, (skill != 0).then_some(skill)))
            })
            .collect();
        let actual: BTreeMap<_, _> = rows(content, "fortune_weights")
            .map(|row| {
                (
                    id(row, "fortune").unwrap(),
                    (id(row, "weight").unwrap(), id(row, "skill")),
                )
            })
            .collect();
        assert!(
            expected == actual,
            "CS_M13_EXIT_FORTUNE_WEIGHTS differs from the release"
        );
    }
    if !rows(content, "fortune_weights").any(|row| number(row, "weight").unwrap_or(0) != 0) {
        return Err("no nonzero fortune weights");
    }
    let npc = fortune_npc(content, nation, inputs).ok_or_else(|| {
        assert!(
            inputs.get::<u32>("PILOT").is_none(),
            "CS_M13_EXIT_PILOT does not open fortune in the configured zone"
        );
        "no hosted NPC opens fortune"
    })?;
    let mut requirements = BTreeMap::new();
    let skills = content.tables.get("skills").unwrap();
    let open = skills.get(open_skill).unwrap();
    let chosen = skills.get(form_skill).unwrap();
    let initial_form = initial_form(content, open, chosen, npc, nation)?;
    let minimum_level = number(open, "required")
        .unwrap()
        .max(number(choice, "group").unwrap())
        .max(1);
    let level = inputs.get("LEVEL").unwrap_or(minimum_level);
    assert!(
        level >= minimum_level,
        "CS_M13_EXIT_LEVEL is below the form requirement"
    );
    required_items(open, None, &mut requirements);
    required_items(chosen, id(choice, "cast_item"), &mut requirements);
    let mut test_items = rows(content, "items")
        .filter(|row| {
            tradeable(*row)
                && number(*row, "lifetime").unwrap_or_default() == 0
                && number(*row, "stack_max").unwrap_or_default() >= 1
        })
        .filter_map(|row| id(row, "id"));
    let fallback_item = test_items.next().ok_or("no item for the offline character")?;
    let reserve_item = inputs.get("A2_ITEM").unwrap_or(fallback_item);
    assert!(
        content.tables["items"].get(reserve_item).is_some(),
        "CS_M13_EXIT_A2_ITEM is unavailable"
    );
    let profile = &content.profile;
    let mut settings = vec![
        ("fortune.enabled", Value::Boolean(true)),
        ("char_seal.enabled", Value::Boolean(true)),
    ];
    let seals = profile.list("char_seal.seal_items").unwrap();
    let results = profile.list("char_seal.sealed_items").unwrap();
    let item = |value: &cs_profile::ProfileValue| match value {
        cs_profile::ProfileValue::Int(id) => u32::try_from(*id).ok(),
        _ => None,
    };
    let blank = inputs
        .get("BLANK_SEAL")
        .or_else(|| seals.first().and_then(item))
        .unwrap_or(fallback_item);
    let result = profile
        .int("char_seal.result")
        .and_then(|id| u32::try_from(id).ok());
    let sealed = inputs
        .get("BOUND_SEAL")
        .or(result)
        .or_else(|| results.first().and_then(item))
        .or_else(|| test_items.find(|id| *id != blank))
        .ok_or("no second tradeable item for the seal overlay")?;
    if seals.is_empty() {
        settings.push((
            "char_seal.seal_items",
            Value::Array(vec![Value::Integer(blank.into())]),
        ));
    } else {
        assert!(
            seals.iter().any(|value| item(value) == Some(blank)),
            "CS_M13_EXIT_BLANK_SEAL is not an accepted seal item"
        );
    }
    if results.is_empty() {
        settings.push((
            "char_seal.sealed_items",
            Value::Array(vec![Value::Integer(sealed.into())]),
        ));
    } else {
        assert!(
            results.iter().any(|value| item(value) == Some(sealed)),
            "CS_M13_EXIT_BOUND_SEAL is not an accepted sealed item"
        );
    }
    if let Some(result) = result {
        assert_eq!(
            result, sealed,
            "CS_M13_EXIT_BOUND_SEAL differs from char_seal.result"
        );
    } else {
        settings.push(("char_seal.result", Value::Integer(sealed.into())));
    }
    inputs.check("PER_DAY", 1u8);
    let a2_slot = inputs.get::<u8>("A2_SLOT").unwrap_or(1);
    let b_free = inputs.get::<u8>("B_FREE_SLOT").unwrap_or(1);
    assert!(
        (1..16).contains(&a2_slot) && (1..16).contains(&b_free),
        "the scenario needs free nonzero character slots"
    );
    overlay.values(content, "item_extras", PackRole::Both, &settings);
    overlay.values(
        content,
        "item_extras_world",
        PackRole::Server,
        &[("fortune.per_day", Value::Integer(1))],
    );
    overlay.values(
        content,
        "characters",
        PackRole::Both,
        &[(
            "characters.slots",
            Value::Integer(
                profile
                    .int("characters.slots")
                    .unwrap()
                    .max(i64::from(a2_slot.max(b_free)) + 1),
            ),
        )],
    );
    let choice = id(choice, "id").unwrap();
    println!(
        "T-IXS-09 zone={} fortune_npc={} choice_skill={open_skill} choice_list={list} choice_row={choice} form_skill={form_skill} form={form} seal_item={blank} sealed_item={sealed} reserve_item={reserve_item}",
        npc.zone, npc.template
    );
    Ok(Setup {
        npc,
        open_skill,
        list,
        choice,
        form_skill,
        form,
        level: level.try_into().unwrap(),
        requirements,
        initial_form,
        blank,
        sealed,
        reserve_item,
        inputs,
    })
}

async fn skill_before_result(peer: &mut Peer, realm: &Realm, seq: u16, skill: u32, allow_failure: bool) {
    let fired = peer
        .before(realm, seq, "automatic skill fire", |msg| match msg {
            ServerMessage::SkillFire(fire) if fire.skill == skill => {
                assert!(fire.seq.is_none());
                Some(true)
            }
            ServerMessage::SkillFailed(fail) if fail.skill == skill => {
                assert!(
                    allow_failure && fail.seq.is_none(),
                    "automatic skill {skill} refused"
                );
                Some(false)
            }
            _ => None,
        })
        .await;
    if fired {
        peer.before(realm, seq, "automatic skill effect", |msg| {
            matches!(msg, ServerMessage::SkillEffect(effect) if effect.skill == skill).then_some(())
        })
        .await;
    }
}

async fn cast_initial_form(
    realm: &Realm,
    setup: &Setup,
    prerequisite: &InitialForm,
    a: &mut Peer,
    gm: &mut Peer,
) {
    gm.gm(
        realm,
        "prerequisite class",
        &format!("class {} {}", prerequisite.class, a.name),
    )
    .await;
    gm.level(realm, a, prerequisite.level.max(setup.level)).await;
    if prerequisite.points != 0 {
        gm.gm(
            realm,
            "prerequisite skill points",
            &format!("skillpoints {} {}", prerequisite.points, a.name),
        )
        .await;
        let mut remaining = prerequisite.points;
        while remaining != 0 {
            let spend = remaining.min(100);
            a.bot.skill_point_spend(prerequisite.page, spend as u8).unwrap();
            a.receive(realm, "prerequisite skill point spend", |msg| match msg {
                ServerMessage::SkillPoints(update)
                    if matches!(
                        update.reason,
                        SkillPointsReason::Spend | SkillPointsReason::Refused
                    ) =>
                {
                    assert_eq!(update.reason, SkillPointsReason::Spend);
                    Some(())
                }
                _ => None,
            })
            .await;
            remaining -= spend;
        }
    }
    for (&item, &count) in &prerequisite.requirements {
        gm.give(realm, a, item, count).await;
    }
    let (target, point) = match prerequisite.aim {
        Aim::Ground => (None, Some(a.position)),
        Aim::SelfOnly | Aim::AroundSelf => (None, None),
        _ => (Some(a.entity), None),
    };
    a.bot
        .skill_cast(SkillCast {
            seq: 2,
            skill: prerequisite.skill,
            target,
            point,
            power: None,
            status: None,
            familiar: None,
        })
        .unwrap();
    let entity = a.entity;
    a.receive(realm, "prerequisite form", |msg| match msg {
        ServerMessage::EntityLooks(looks) if looks.id == entity && looks.form == prerequisite.form => {
            Some(())
        }
        ServerMessage::SkillFailed(fail) if fail.seq == Some(2) => {
            panic!("prerequisite form cast refused ({:?})", fail.code)
        }
        _ => None,
    })
    .await;
    gm.gm(
        realm,
        "clear prerequisite cooldowns",
        &format!("cooldowns {}", a.name),
    )
    .await;
}

async fn summon_to_fortune(peer: &mut Peer, realm: &Realm, gm: &mut Peer) {
    gm.gm(realm, "summon to fortune NPC", &format!("summon {}", peer.name))
        .await;
    let change = peer
        .receive(realm, "arrival in fortune zone", |msg| match msg {
            ServerMessage::ZoneChange(change) => Some(change.clone()),
            _ => None,
        })
        .await;
    assert_eq!(change.zone, gm.zone);
    let entry = timeout(WAIT, peer.bot.zone_ready(change.zone))
        .await
        .unwrap()
        .unwrap();
    peer.zone = entry.entered.zone;
    peer.position = change.position;
    assert!(matches!(
        realm
            .command(peer.zone, Command::Protect(peer.entity, false))
            .await,
        Reply::Applied
    ));
}

async fn form(realm: &Realm, setup: &Setup, a: &mut Peer, b: &mut Peer, gm: &mut Peer) {
    gm.level(realm, a, setup.level).await;
    for (&item, &count) in &setup.requirements {
        gm.give(realm, a, item, count).await;
    }
    a.bot
        .skill_cast(SkillCast {
            seq: 1,
            skill: setup.open_skill,
            target: None,
            point: None,
            power: None,
            status: None,
            familiar: None,
        })
        .unwrap();
    let open = a
        .receive(realm, "FormChoiceOpen", |msg| match msg {
            ServerMessage::FormChoiceOpen(open) => Some(open.clone()),
            ServerMessage::SkillFailed(fail) if fail.seq == Some(1) => {
                panic!("choice skill refused ({:?})", fail.code)
            }
            _ => None,
        })
        .await;
    assert_eq!((open.skill, u32::from(open.list)), (setup.open_skill, setup.list));
    assert!(open.rows.contains(&setup.choice));
    if setup.initial_form.is_some() {
        // SKS-031(7) can require a prior form to open the list, while IXS-003
        // requires the character's base form when choosing from it.
        gm.gm(realm, "clear initial form", &format!("unstatus * {}", a.name))
            .await;
    }
    a.bot
        .form_choose(FormChoose {
            seq: 1,
            token: open.token,
            row: setup.choice,
        })
        .unwrap();
    skill_before_result(a, realm, 1, setup.form_skill, false).await;
    a.ok(realm, 1).await;
    b.receive(realm, "observer sees form", |msg| {
        matches!(msg, ServerMessage::EntityLooks(looks) if looks.id == a.entity && looks.form == setup.form)
            .then_some(())
    })
    .await;
}

async fn interact(a: &mut Peer, realm: &Realm, npc: EntityId, setup: FortuneNpc) {
    a.bot.interact(npc).unwrap();
    if let Some((menu, index)) = setup.menu {
        let menu_open = |msg: &ServerMessage| matches!(msg, ServerMessage::NpcMenu(value) if value.npc == npc && value.menu == menu);
        let more = a
            .receive(realm, "fortune NPC menu or quest list", |msg| {
                if let ServerMessage::NpcQuestList(list) = msg
                    && list.npc == npc
                {
                    assert!(list.more, "fortune NPC's quest list has no More action");
                    return Some(true);
                }
                menu_open(msg).then_some(false)
            })
            .await;
        if more {
            a.bot.npc_quest_choose(NpcQuestChoose { npc, quest: 0 }).unwrap();
            a.receive(realm, "fortune NPC menu after More", |msg| {
                menu_open(msg).then_some(())
            })
            .await;
        }
        a.bot.npc_menu_choice(npc, menu, index).unwrap();
    }
}

async fn fortune_open(a: &mut Peer, realm: &Realm, npc: EntityId, setup: &Setup) -> FortuneOpen {
    interact(a, realm, npc, setup.npc).await;
    a.receive(realm, "FortuneOpen", |msg| match msg {
        ServerMessage::FortuneOpen(open) => {
            assert!(open.npc == Some(npc) && u64::from(open.cards) == realm.int("fortune.cards"));
            setup.inputs.check("CARDS", open.cards);
            Some(open.clone())
        }
        ServerMessage::NpcWindowClose(close) if close.code.is_some() => {
            panic!("fortune opening refused ({:?})", close.code)
        }
        _ => None,
    })
    .await
}

async fn fortune(realm: &Realm, setup: &Setup, a: &mut Peer, npc: EntityId) {
    let clock = setup.inputs.utc("CLOCK").unwrap_or(CLOCK);
    let next_day = setup
        .inputs
        .utc("NEXT_DAY")
        .unwrap_or_else(|| clock - clock.rem_euclid(SECS_PER_DAY) + SECS_PER_DAY);
    assert_eq!(
        next_day.div_euclid(SECS_PER_DAY),
        clock.div_euclid(SECS_PER_DAY) + 1,
        "CS_M13_EXIT_NEXT_DAY must be on the next UTC day"
    );
    realm.server.set_fortune_time_for_test(clock);
    let open = fortune_open(a, realm, npc, setup).await;
    a.bot
        .fortune_draw(FortuneDraw {
            seq: 2,
            token: open.token,
            pick: setup.inputs.get("PICK").unwrap_or(0),
        })
        .unwrap();
    let card = a
        .before(realm, 2, "FortuneCard", |msg| match msg {
            ServerMessage::FortuneCard(card) => Some(card.clone()),
            _ => None,
        })
        .await;
    assert_eq!(card.token, open.token);
    let weight = realm.server.content().tables["fortune_weights"]
        .get(u32::from(card.fortune))
        .unwrap();
    assert!(number(weight, "weight").unwrap() > 0);
    println!("T-IXS-09 fortune={}", card.fortune);
    a.ok(realm, 2).await;
    a.bot
        .fortune_accept(FortuneAccept {
            seq: 3,
            token: open.token,
        })
        .unwrap();
    if let Some(skill) = id(weight, "skill") {
        skill_before_result(a, realm, 3, skill, true).await;
    }
    a.ok(realm, 3).await;

    let before = a.trace.len();
    interact(a, realm, npc, setup.npc).await;
    if setup.npc.menu_refusal {
        a.receive(realm, "daily fortune limit", |msg| match msg {
            ServerMessage::NpcWindowClose(close) if close.code.is_some() => {
                assert_eq!(
                    (close.npc, close.window, close.code),
                    (npc, NpcWindow::Menu, Some(ItemCode::NotAllowed))
                );
                assert_eq!(close.detail.as_ref().unwrap().text, "items.fortune.used");
                Some(())
            }
            _ => None,
        })
        .await;
    } else {
        // IXS-011 routes a refused event opening through its event's failure path.
        a.sync(realm).await;
    }
    assert!(
        !a.trace[before..]
            .iter()
            .any(|msg| matches!(msg, ServerMessage::FortuneOpen(_)))
    );
    realm.server.set_fortune_time_for_test(next_day);
    let next = fortune_open(a, realm, npc, setup).await;
    assert_ne!(next.token, open.token);
    a.bot
        .fortune_close(FortuneClose {
            token: next.token,
            reason: FortuneCloseReason::Closed,
        })
        .unwrap();
    a.sync(realm).await;
}

async fn reserve(realm: &Realm, setup: &Setup, a: &Peer) -> (CharId, CharacterState) {
    let storage = realm.server.storage();
    let account = storage.get_account_by_name(A).unwrap().await.unwrap().unwrap();
    let start = starting_character(
        realm.server.content(),
        a.zone,
        realm.nation,
        A2,
        GmLevel::Player,
        a.position,
    );
    let serial = storage.reserve_item_serials(WORLD).unwrap().await.unwrap().start;
    let area = bag_areas(realm.server.content())[0];
    let min_level = realm.int("char_seal.min_level").max(1);
    let level = setup.inputs.get("A2_LEVEL").unwrap_or(min_level);
    assert!(
        level >= min_level,
        "CS_M13_EXIT_A2_LEVEL is below char_seal.min_level"
    );
    let state = CharacterState {
        zone: a.zone,
        position: a.position,
        level: level.try_into().unwrap(),
        money: setup.inputs.get("A2_COPPER").unwrap_or(17),
        hp: u32::MAX,
        mp: u32::MAX,
        stats: start.stats,
        inventory: vec![cs_storage::InventorySlot {
            place: cs_storage::ItemPlace { area, index: 0 },
            item: cs_storage::ItemInstance {
                serial,
                item: setup.reserve_item,
                count: setup.inputs.get("A2_ITEM_COUNT").unwrap_or(1),
                durability: 0,
                state: 0,
                expires: None,
                props: vec![],
            },
        }]
        .into(),
        ..Default::default()
    };
    let character = storage
        .create_character(NewCharacter {
            account_id: account.id,
            world: WORLD,
            slot: setup.inputs.get("A2_SLOT").unwrap_or(1),
            name: A2.into(),
            nation: realm.nation,
            race: start.race,
            class: start.class,
            appearance: vec![],
            state: state.clone(),
        })
        .unwrap()
        .await
        .unwrap();
    (character.id, state)
}

async fn candidates(
    peer: &mut Peer,
    realm: &Realm,
    seq: u16,
    mode: SealMode,
    at: &Pos,
    serial: u64,
) -> SealCandidates {
    peer.bot
        .seal_list(SealList {
            seq,
            mode,
            at: at.clone(),
            serial,
        })
        .unwrap();
    let candidates = peer
        .before(realm, seq, "SealCandidates", |msg| match msg {
            ServerMessage::SealCandidates(value) => Some(value.clone()),
            _ => None,
        })
        .await;
    assert_eq!((candidates.mode, candidates.serial), (mode, serial));
    peer.ok(realm, seq).await;
    candidates
}

async fn return_to_list(peer: &mut Peer, realm: &Realm) -> CharacterList {
    peer.bot
        .send(ClientMessage::ReturnToCharacterSelect(ReturnToCharacterSelect {}))
        .unwrap();
    peer.receive(realm, "CharacterList", |msg| match msg {
        ServerMessage::CharacterList(list) => Some(list.clone()),
        _ => None,
    })
    .await
}

async fn trade_seal(realm: &Realm, a: &mut Peer, b: &mut Peer, at: Pos, serial: u64) -> Pos {
    a.bot.ask_trade(b.entity).unwrap();
    a.trade_state(realm, TradePhase::Waiting, None).await;
    b.receive(realm, "seal TradeAsked", |msg| {
        matches!(msg, ServerMessage::TradeAsked(asked) if asked.from == a.entity).then_some(())
    })
    .await;
    b.bot.answer_trade(true).unwrap();
    a.trade_state(realm, TradePhase::Open, None).await;
    b.trade_state(realm, TradePhase::Open, None).await;
    a.bot
        .offer_trade(TradeOffer {
            seq: 6,
            at,
            serial,
            count: 1,
        })
        .unwrap();
    a.ok(realm, 6).await;
    b.receive(realm, "seal TradeOffers", |msg| {
        matches!(msg, ServerMessage::TradeOffers(offers) if offers.items.iter().any(|item| item.inst.serial == serial)).then_some(())
    }).await;
    a.bot.decide_trade().unwrap();
    b.partner_decided(realm).await;
    b.bot.decide_trade().unwrap();
    a.inventory(realm, InventoryReason::Trade, 0).await;
    let update = b.inventory(realm, InventoryReason::Trade, 0).await;
    a.trade_state(realm, TradePhase::None, Some(TradeReason::Done))
        .await;
    b.trade_state(realm, TradePhase::None, Some(TradeReason::Done))
        .await;
    update
        .changes
        .into_iter()
        .find(|slot| slot.inst.as_ref().is_some_and(|inst| inst.serial == serial))
        .unwrap()
        .pos
}

async fn seal(
    realm: &Realm,
    setup: &Setup,
    a: &mut Peer,
    b: &mut Peer,
    gm: &mut Peer,
    (a2, original): (CharId, CharacterState),
) {
    let (at, blank) = gm.give(realm, a, setup.blank, 1).await;
    let cost = realm.int("char_seal.cost");
    setup.inputs.check("SEAL_COST", cost);
    gm.money(realm, a, cost).await;
    let a2_slot = setup.inputs.get::<usize>("A2_SLOT").unwrap_or(1);
    let b_free = setup.inputs.get::<u8>("B_FREE_SLOT").unwrap_or(1);
    let options = candidates(a, realm, 4, SealMode::Seal, &at, blank.serial).await;
    for (index, expected, selectable) in [(0, a.id, false), (a2_slot, a2, true)] {
        let option = &options.slots[index];
        assert_eq!(
            (option.character.as_ref().unwrap().id, option.selectable),
            (expected.0, selectable)
        );
    }
    a.bot
        .seal_character(SealCharacter {
            seq: 5,
            at,
            serial: blank.serial,
            character: a2.0,
            name: A2.into(),
            code: "exit-test-code".into(),
        })
        .unwrap();
    let update = a.inventory(realm, InventoryReason::Seal, 5).await;
    assert_eq!(update.money.unwrap_or(0), 0);
    let sealed = update
        .changes
        .into_iter()
        .find(|slot| slot.inst.as_ref().is_some_and(|inst| inst.item == setup.sealed))
        .unwrap();
    let inst = sealed.inst.unwrap();
    assert_eq!(inst.count, 1);
    let serial = inst.serial;
    a.before(realm, 5, "new SealRecords", |msg| {
        matches!(msg, ServerMessage::SealRecords(records) if records.records.iter().any(|record| record.serial == serial && record.name == A2 && record.level == original.level)).then_some(())
    }).await;
    a.ok(realm, 5).await;
    let destination = trade_seal(realm, a, b, sealed.pos, serial).await;
    let list = return_to_list(a, realm).await;
    assert!(list.slots.iter().flatten().all(|slot| slot.id != a2.0));
    let options = candidates(b, realm, 1, SealMode::Unseal, &destination, serial).await;
    let slot = &options.slots[usize::from(b_free)];
    assert!(slot.character.is_none() && slot.selectable);
    b.bot
        .unseal_character(UnsealCharacter {
            seq: 2,
            at: destination,
            serial,
            slot: b_free,
        })
        .unwrap();
    b.inventory(realm, InventoryReason::Seal, 2).await;
    b.before(realm, 2, "removed SealRecords", |msg| {
        matches!(msg, ServerMessage::SealRecords(records) if records.removed.contains(&serial)).then_some(())
    })
    .await;
    b.ok(realm, 2).await;
    let list = return_to_list(b, realm).await;
    let restored = list.slots[usize::from(b_free)].as_ref().unwrap();
    assert!(restored.id == a2.0 && restored.level == original.level && restored.name == A2);
    let entered = timeout(WAIT, b.bot.select_character(a2.0))
        .await
        .unwrap()
        .unwrap();
    assert!(
        entered.zone == original.zone
            && entered.self_state.id == a2.0
            && entered.self_state.level == original.level
    );
    let entry = timeout(WAIT, b.bot.zone_ready(entered.zone))
        .await
        .unwrap()
        .unwrap();
    let actual = entry.inventory.unwrap();
    assert_eq!(actual.money, original.money);
    assert_eq!(actual.slots.len(), original.inventory.len());
    let slot = &actual.slots[0];
    let expected = &original.inventory[0];
    assert!(
        slot.pos.area == expected.place.area
            && slot.pos.index == expected.place.index
            && slot.inst.item == expected.item.item
            && slot.inst.serial == expected.item.serial
            && slot.inst.count == expected.item.count
            && slot.inst.durability == expected.item.durability
            && slot.inst.state == expected.item.state
            && slot.inst.expires.is_none()
            && slot.inst.props.is_empty()
    );
    b.entity = entered.entity;
    b.sync(realm).await;
}

async fn run(realm: &Realm, setup: &Setup) -> [Peer; 2] {
    let zone = setup.npc.zone;
    let (npc, position) = realm
        .npc(zone, setup.npc.template, setup.inputs.coordinates("PILOT_XYZ"))
        .await;
    let (mut a, mut b, mut gm) = if let Some(prerequisite) = &setup.initial_form
        && prerequisite.zone != zone
    {
        let gm = realm.join(GM, zone, position).await;
        let a = realm
            .join(A, prerequisite.zone, realm.anchor(prerequisite.zone))
            .await;
        let b_pos = if prerequisite.choice_zone == zone {
            position
        } else {
            realm.anchor(prerequisite.choice_zone)
        };
        let b = realm.join(B, prerequisite.choice_zone, b_pos).await;
        (a, b, gm)
    } else {
        realm.trio(zone, position).await
    };
    if let Some(prerequisite) = &setup.initial_form {
        cast_initial_form(realm, setup, prerequisite, &mut a, &mut gm).await;
        if a.zone != prerequisite.choice_zone {
            summon_to_fortune(&mut a, realm, &mut gm).await;
        }
        b.sync(realm).await;
    }
    let offline = reserve(realm, setup, &a).await;
    form(realm, setup, &mut a, &mut b, &mut gm).await;
    if a.zone != zone {
        summon_to_fortune(&mut a, realm, &mut gm).await;
        summon_to_fortune(&mut b, realm, &mut gm).await;
    }
    fortune(realm, setup, &mut a, npc).await;
    let factor_position = setup.inputs.coordinates("FACTOR_XYZ");
    let factor_position = if let Some(factor) = setup.inputs.get("FACTOR") {
        Some(realm.npc(zone, factor, factor_position).await.1)
    } else {
        factor_position
    };
    if let Some([x, _, z]) = factor_position {
        gm.gm(realm, "go to the seal factor", &format!("goto {zone} {x} {z}"))
            .await;
        for peer in [&mut a, &mut b] {
            gm.gm(realm, "summon to seal factor", &format!("summon {}", peer.name))
                .await;
            peer.receive(realm, "arrive at seal factor", |msg| {
                matches!(msg, ServerMessage::Teleport(_)).then_some(())
            })
            .await;
        }
    }
    seal(realm, setup, &mut a, &mut b, &mut gm, offline).await;
    [a, b]
}

#[tokio::test]
async fn t_ixs_09_m13_exit_bot_session() {
    exercise("T-IXS-09", 130509, prepare, run).await;
}
