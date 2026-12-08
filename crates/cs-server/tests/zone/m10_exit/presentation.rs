use std::collections::{BTreeMap, BTreeSet};

use cs_formats::{
    events::{Event, EventSet, GLOBAL_ID},
    table::{Table, Value as Cell},
    zone_server::ZoneServer,
};
use cs_pack_core::{AssetKind, Role};
use cs_server::content::ContentBundle;

use super::{Npc, Scenario, oracle};

fn table(content: &ContentBundle, name: &str) -> Option<Table> {
    let id = cs_profile::compiled_table_id(name).parse().unwrap();
    content.resolver.get(&id)?;
    let schema = content.profile.tables().schema(name).unwrap();
    let bytes = content
        .resolver
        .read(&id)
        .unwrap_or_else(|err| panic!("{id}: {err}"));
    Some(Table::from_bytes_expecting(&bytes, schema).unwrap())
}

pub(super) fn verify_tip(content: &ContentBundle, scenario: &Scenario, require_all: bool) -> bool {
    let kill_quests: BTreeSet<_> = content.tables["quest_steps"]
        .rows()
        .filter(|row| !oracle::list(row.get("kills")).is_empty())
        .map(|row| oracle::uint(row.get("quest")))
        .collect();
    let tips = table(content, "tips");
    let candidates = tips.iter().flat_map(Table::rows).filter_map(|row| {
        let condition = row.get("quest")?;
        let Some(Cell::Enum { name: "done", .. }) = oracle::field(&condition, "status") else {
            return None;
        };
        let quest = oracle::uint(oracle::field(&condition, "quest"));
        kill_quests
            .contains(&quest)
            .then(|| (oracle::uint(row.get("id")), quest))
    });
    let candidates: Vec<_> = candidates.collect();
    let Some(&(tip, quest)) = candidates
        .iter()
        .find(|&&(_, quest)| quest == u64::from(scenario.kill_quest))
        .or_else(|| candidates.first())
    else {
        assert!(
            !require_all,
            "T-NQS-18 requires a done tip for a kill quest on this release"
        );
        eprintln!("T-NQS-18 skipped the tip check: no tips row triggers on a kill quest's done status (#49)");
        return false;
    };
    assert!(
        scenario
            .tip
            .is_some_and(|tip| { candidates.contains(&(u64::from(tip), u64::from(scenario.kill_quest))) }),
        "T-NQS-18 found tips row {tip} for kill quest {quest}; configure CS_M10_EXIT_TIP={tip} \
         with CS_M10_EXIT_KILL_QUEST={quest}"
    );
    true
}

pub(super) struct Scene {
    pub npc: Npc,
    pub id: u32,
}

type Events<'a> = BTreeMap<&'a str, BTreeMap<u32, Event>>;

fn scene_actions(events: &Events<'_>, local: &str, dialogue: u32) -> Vec<(u32, u32)> {
    let mut scenes = Vec::new();
    let mut visited = BTreeSet::new();
    let mut pending = vec![dialogue];
    let number = |value: &toml::Value| u32::try_from(value.as_integer()?).ok();
    while let Some(id) = pending.pop() {
        if !visited.insert(id) {
            continue;
        }
        let Some(event) = events
            .get(local)
            .and_then(|set| set.get(&id))
            .or_else(|| events.get(GLOBAL_ID)?.get(&id))
        else {
            continue;
        };
        pending.extend(event.otherwise);
        for action in &event.actions {
            pending.extend(action.get("on_fail").and_then(number));
            match action.get("op").and_then(toml::Value::as_str) {
                Some("run" | "prompt") => pending.extend(action.get("event").and_then(number)),
                Some("menu") => pending.extend(
                    action
                        .get("choices")
                        .and_then(toml::Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|choice| choice.get("event").and_then(number)),
                ),
                Some("story_scene")
                    if action.get("to").and_then(toml::Value::as_str).unwrap_or("self") == "self" =>
                {
                    scenes.push((id, action.get("scene").and_then(number).unwrap()));
                }
                _ => {}
            }
        }
    }
    scenes
}

pub(super) fn verify_scene(content: &ContentBundle, scenario: &Scenario, require_all: bool) -> Option<Scene> {
    let assets = || {
        content
            .resolver
            .assets_for(Role::Server)
            .map(|asset| asset.entry())
    };
    let events: Events<'_> = assets()
        .filter(|asset| asset.kind == AssetKind::Events)
        .map(|asset| {
            let bytes = content.resolver.read(&asset.id).unwrap();
            let events = EventSet::from_slice(&bytes).unwrap();
            (
                asset.id.as_str(),
                events.events.into_iter().map(|event| (event.id, event)).collect(),
            )
        })
        .collect();
    let zones: Vec<_> = assets()
        .filter(|asset| asset.id.as_str().ends_with(".cszsrv"))
        .map(|asset| ZoneServer::from_slice(&content.resolver.read(&asset.id).unwrap()).unwrap())
        .collect();
    let mut scopes = BTreeMap::<u32, BTreeSet<&str>>::new();
    for zone in &zones {
        for spawn in &zone.spawns {
            scopes
                .entry(spawn.template)
                .or_default()
                .insert(zone.events.as_deref().unwrap_or(GLOBAL_ID));
        }
    }
    let talks: BTreeMap<u32, u32> = content.tables["npc_combat"]
        .rows()
        .filter(|row| matches!(row.get("talk"), Some(Cell::Enum { name: "event", .. })))
        .map(|row| {
            (
                oracle::uint(row.get("id")).try_into().unwrap(),
                oracle::uint(row.get("talk_arg")).try_into().unwrap(),
            )
        })
        .collect();
    let start_scope = content.hosted_zones[&scenario.zone]
        .data
        .events
        .as_deref()
        .unwrap_or(GLOBAL_ID);
    if let (Some(npc), Some(dialogue), Some(event), Some(id)) = (
        scenario.storyteller,
        scenario.dialogue,
        scenario.scene_event,
        scenario.scene,
    ) && talks.get(&npc.template) == Some(&dialogue)
        && scene_actions(&events, start_scope, dialogue).contains(&(event, id))
    {
        assert!(
            table(content, "story_scenes").is_some_and(|scenes| scenes.get(id).is_some()),
            "missing story_scenes row {id} for event {event}"
        );
        return Some(Scene { npc, id });
    }

    // Inspect the complete table, including NPCs outside the configured zone.
    let global = BTreeSet::from([GLOBAL_ID]);
    let candidate = talks.into_iter().find_map(|(npc, dialogue)| {
        scopes
            .get(&npc)
            .unwrap_or(&global)
            .iter()
            .copied()
            .find_map(|scope| scene_actions(&events, scope, dialogue).into_iter().next())
            .map(|(event, scene)| (npc, dialogue, event, scene))
    });
    if let Some((npc, dialogue, event, scene)) = candidate {
        panic!(
            "T-NQS-18 found npc_combat row {npc} with a self-targeted story_scene; configure \
             CS_M10_EXIT_STORY_NPC={npc}, CS_M10_EXIT_DIALOGUE={dialogue}, \
             CS_M10_EXIT_SCENE_EVENT={event}, CS_M10_EXIT_SCENE={scene}"
        );
    }
    assert!(
        !require_all,
        "T-NQS-18 requires a self-targeted story scene on this release"
    );
    eprintln!("T-NQS-18 skipped the scene check: no talk = event NPC runs a self-targeted story_scene (#49)");
    None
}
