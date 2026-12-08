use cs_client::session::{
    m13::CompanionCode,
    messages::{ClientMessage, CompanionRole, ItemCode, Pos, ServerMessage},
};
use cs_engine::assets::ReleaseProfile;
use cs_platform::input::{InputEvent, KeyCode, MouseButton, TextEvent};
use cs_profile::{MAX_FILE_BYTES, ProfileSource};
use cs_storage::{AccountId, CharacterState, GmLevel, InventorySlot, ItemInstance, ItemPlace, NewCharacter};

use super::{
    fixture::{FIRST_ZONE, WORLD, seed_character, server_with_files},
    harness::{LiveSession, Presentation, client_source, step_until},
    m8::ui::{click, core, drag, tap, text, visible},
};

#[path = "../fixtures/familiar_ui.rs"]
mod fixture;

const ITEMS: &str = "
[[row]]
id=610
name='item.test_familiar'
slots=[1]
familiar='familiar'
familiar_kind=1
[[row]]
id=611
name='item.test_egg'
familiar='egg'
familiar_kind=1
[[row]]
id=612
name='item.test_food'
familiar_food=250
stack_max=10
";

#[tokio::test]
async fn keeper_hatches_named_familiar_and_hud_feeds_commands_and_dismisses_it() {
    let (_temp, server) = server_with_files(|files| {
        let manifest = files.get_mut(cs_profile::MANIFEST_ID).unwrap();
        *manifest = std::str::from_utf8(manifest).unwrap()
            .replace("\"logout\"", "\"logout\", \"companions\", \"companions_world\"").into_bytes();
        for (id, content) in [
            ("profile/companions.toml", "[familiars]\nslot=1\nloot_supply='number = 612'"),
            ("profile/world/companions.toml", "[familiars]\nzones=[1]\nsatiety_start=5000\nsatiety_decay=0\nmax_per_character=5"),
            ("tables/items.toml", ITEMS),
            ("tables/inventory_areas.toml", fixture::AREAS),
            ("tables/companion_kinds.toml", "[[row]]\nid=1\nkey='test_kind'\nrole='familiar'\ntemplate=41\nitem=610\nhp=100\nmp=20"),
            ("tables/npc_templates.toml", "[[row]]\nid=41\nkind='npc'\nname='npc.keeper'"),
            ("tables/npc_combat.toml", "[[row]]\nid=41\naggression='peaceful'\nmenu=1\nservice=1"),
            ("tables/npc_menus.toml", "[[row]]\nid=1\nchoices=[{control='btn_care',action='service'}]"),
            ("tables/item_services.toml", "[[row]]\nid=1\nkey='care'\nwindow='familiar_service'\ntext='optional'\ninputs=[{role=0,key='target',slots=1,required=1,accept='number = 611'}]\noutcomes=[{id=1,key='hatched',animation='none'},{id=2,key='failed',animation='failure'}]"),
            ("tables/service_recipes.toml", "[[row]]\nservice=1\nid=1\ntext='required'\nmatch=[{role=0,condition='number = 611'}]\nmaterials=[]\ncost=0\nchance=1000000\nsuccess={outcome=1,target='keep',consume=[],familiar='hatch'}\nfailure={outcome=2,target='keep',consume=[]}"),
            ("tables/skills.toml", "[[row]]\nid=71\nname='skill.test_call'\naim='self'\naffects='self'"),
            ("tables/skill_effects.toml", "[[row]]\nskill=71\norder=0\nkind='familiar'\nfamiliar_action='summon'"),
            ("zones/synthetic.cszsrv", "format=1\nstart={position=[6.0,0.0,5.0],heading=0.0}\n[[spawn]]\ntemplate=41\nposition=[7.0,0.0,5.0]\nheading=0.0"),
        ] {
            files.insert(id.into(), content.as_bytes().to_vec());
        }
    }).await;
    let name = "TestKeeper";
    seed_character(
        &server,
        name,
        GmLevel::Player,
        NewCharacter {
            account_id: AccountId(0),
            world: WORLD,
            slot: 0,
            name: name.into(),
            nation: 1,
            race: 1,
            class: 1,
            appearance: vec![0, 0],
            state: CharacterState {
                zone: FIRST_ZONE,
                position: [6.0, 0.0, 5.0],
                hp: 40,
                mp: 20,
                inventory: [611, 612]
                    .into_iter()
                    .enumerate()
                    .map(|(index, item)| InventorySlot {
                        place: ItemPlace {
                            area: 1,
                            index: index as u16,
                        },
                        item: ItemInstance {
                            serial: 500 + index as u64,
                            item,
                            count: 1,
                            durability: 0,
                            state: 0,
                            expires: None,
                            props: vec![],
                        },
                    })
                    .collect(),
                ..Default::default()
            },
        },
    )
    .await;
    let mut source = client_source(
        r#"
cmd.list=[
    {word='hud.test.dismiss',action='companion',arg='dismiss'},
    {word='hud.test.loot',action='companion',arg='stance:loot'},
]
"#,
        "\"hud.test.dismiss\"='pet away'\n\"hud.test.loot\"='pet gather'",
    );
    source.insert(cs_profile::MANIFEST_ID, "name='test-familiar'\nversion='1.0.0'\nprofile_api='1.14'\n[parts]\nvalues=['hud','effects','items','companions','companions_ui']");
    source.insert(
        "profile/companions.toml",
        "[familiars]\nslot=1\nloot_supply='number = 612'",
    );
    source.insert("profile/items.toml", "");
    source.insert(
        "strings/en/items.toml",
        r#"
"items.cannot_equip" = "Cannot equip"
"items.destroy_confirm" = "Destroy this item?"
"items.count.quantity" = "Quantity"
"#,
    );
    source.insert(
        "profile/ui/items.toml",
        r#"
[iwn.services.care]
cells = [{ role=0, controls=['input_cell'] }]
result_cells = ['result_cell']
text_when = [{ role=0, condition='familiar = egg' }]
final_name = true
"#,
    );
    let release = ReleaseProfile(&server.content().resolver);
    for table in [
        "equipment_slots",
        "inventory_areas",
        "items",
        "item_services",
        "npc_templates",
        "npc_menus",
        "skills",
        "skill_effects",
        "companion_kinds",
    ] {
        let id = cs_profile::compiled_table_id(table);
        source.insert(&id, release.read(&id, MAX_FILE_BYTES).unwrap());
    }
    fixture::layouts(&mut source, true);
    let presentation = Presentation::new();
    let mut client = LiveSession::enter(&server, &source, &presentation, name).await;
    let keeper = std::cell::Cell::new(None);
    step_until(&mut [&mut client], "keeper and egg arrive", |[client]| {
        keeper.set(client.received.iter().find_map(|message| match message {
            ServerMessage::EntitySpawn {
                id,
                template: 41,
                companion: None,
                ..
            } => Some(*id),
            _ => None,
        }));
        keeper.get().is_some() && core(&client.front).copy.slots.contains_key(&(1, 0))
    })
    .await;
    let keeper = keeper.get().unwrap();
    client
        .front
        .send_world(ClientMessage::Interact { target: keeper })
        .unwrap();
    step_until(&mut [&mut client], "keeper offers service", |[client]| {
        client
            .received
            .iter()
            .any(|message| matches!(message, ServerMessage::NpcMenu { npc, menu: 1, .. } if *npc == keeper))
    })
    .await;
    click(&mut client, "npc_menu", "btn_care");
    step_until(&mut [&mut client], "familiar service opens", |[client]| {
        visible(&client.front, "familiar_service")
    })
    .await;
    drag(&mut client, "familiar_service", "a_slot_0", "input_cell");
    click(&mut client, "familiar_service", "edit_name");
    client
        .front
        .queue_input(InputEvent::Text(TextEvent::Chars("Juniper".into())));
    client.step();
    click(&mut client, "familiar_service", "btn_ok");
    step_until(&mut [&mut client], "hatched record rendered", |[client]| {
        text(&client.front, "familiar_service", "txt_final_name") == "Juniper"
    })
    .await;
    let record = client
        .received
        .iter()
        .find_map(|message| match message {
            ServerMessage::FamiliarRecords { records, .. } => {
                records.iter().find(|record| record.name == "Juniper")
            }
            _ => None,
        })
        .unwrap()
        .clone();
    let (area, index) = *core(&client.front)
        .copy
        .slots
        .iter()
        .find(|(_, item)| item.serial == record.serial)
        .unwrap()
        .0;
    click(&mut client, "familiar_service", "btn_close");
    client
        .front
        .send_world(ClientMessage::ItemMove {
            seq: 900,
            from: Pos { area, index },
            to: Pos { area: 0, index: 1 },
            count: 0,
            serial: record.serial,
        })
        .unwrap();
    step_until(&mut [&mut client], "hatched item equipped", |[client]| {
        core(&client.front)
            .copy
            .slots
            .get(&(0, 1))
            .is_some_and(|item| item.serial == record.serial)
    })
    .await;
    client
        .front
        .send_world(ClientMessage::SkillCast {
            seq: 901,
            skill: 71,
            target: None,
            point: None,
            power: None,
            status: None,
            familiar: None,
        })
        .unwrap();
    let pet = std::cell::Cell::new(None);
    step_until(
        &mut [&mut client],
        "summon updates the entity and HUD",
        |[client]| {
            pet.set(client.received.iter().find_map(|message| match message {
                ServerMessage::CompanionInfo {
                    id,
                    role: CompanionRole::Familiar,
                    serial: Some(serial),
                    ..
                } if *serial == record.serial => Some(*id),
                _ => None,
            }));
            visible(&client.front, "familiar_vitals")
                && text(&client.front, "familiar_vitals", "pet_label") == "Juniper"
                && pet.get().is_some_and(|id| {
                    client
                        .front
                        .world_entities()
                        .unwrap()
                        .get(id)
                        .is_some_and(|entity| entity.name == "Juniper")
                })
        },
    )
    .await;
    let pet = pet.get().unwrap();
    tap(&mut client, KeyCode::KeyF);
    click(&mut client, "familiar", "btn_items");
    drag(&mut client, "familiar_items", "area_bag_1", "area_feed");
    click(&mut client, "familiar_items", "group_feed_confirm/btn_ok");
    step_until(&mut [&mut client], "feeding raises satiety", |[client]| {
        client.received.iter().any(|message| {
            matches!(
                message,
                ServerMessage::FamiliarFeedResult {
                    code: ItemCode::Ok,
                    gain: 250,
                    ..
                }
            )
        }) && text(&client.front, "familiar_vitals", "txt_satiety") == "52/100"
    })
    .await;
    tap(&mut client, KeyCode::KeyV);
    step_until(&mut [&mut client], "stance change", |[client]| {
        client.received.iter().any(|message| {
            matches!(
                message,
                ServerMessage::CompanionCommandResult {
                    code: CompanionCode::Ok,
                    stance: Some(cs_client::session::m13::Stance::Protect),
                    ..
                }
            )
        })
    })
    .await;
    client.click_entity(pet, MouseButton::Left);
    chat(&mut client, "/pet gather");
    step_until(&mut [&mut client], "refusal text in HUD", |[client]| {
        client
            .front
            .hud()
            .unwrap()
            .chat_lines(true)
            .any(|line| line.text == "Your companion needs supplies to collect loot.")
    })
    .await;
    chat(&mut client, "/pet away");
    step_until(&mut [&mut client], "dismiss clears entity and HUD", |[client]| {
        !visible(&client.front, "familiar_vitals")
            && !visible(&client.front, "familiar_bar")
            && client.front.world_entities().unwrap().get(pet).is_none()
    })
    .await;
    drop(client);
    server.shutdown().await.unwrap();
}

fn chat(client: &mut LiveSession<'_>, message: &str) {
    use cs_platform::input::{ButtonState, LogicalKey, NamedKey};
    for state in [ButtonState::Pressed, ButtonState::Released] {
        client.key(KeyCode::Enter, LogicalKey::Named(NamedKey::Enter), state);
        client.step();
    }
    client
        .front
        .queue_input(InputEvent::Text(TextEvent::Chars(message.into())));
    client.step();
    for state in [ButtonState::Pressed, ButtonState::Released] {
        client.key(KeyCode::Enter, LogicalKey::Named(NamedKey::Enter), state);
        client.step();
    }
}
