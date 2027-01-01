//! Fast in-process tests of the helper's front-end rules (HLP-024, HLP-085, HLP-090 to HLP-092).

use std::{cell::RefCell, rc::Rc};

use cs_formats::table::{KeyRef, Lookup, Table, source};
use cs_profile::{
    MANIFEST_ID, MemorySource, Profile,
    engine::{engine_tables, profile_schema},
};

use super::*;
use crate::{
    front::{
        FrontOptions, SessionPort,
        messages::{CharacterState, CharacterSummary, ClientMessage as FrontMessage, SessionRole},
        roles::FrontContent,
        screens::world::WorldPlayer,
        session::{SessionError, SessionEvent},
    },
    session::{
        m10::ClientMessage as Request,
        messages::{CharState, EntityKind, SocialTag, SpawnPlayer},
        npc::{QuestRecord, QuestStatus, QuestUpdateReason},
    },
    world::entities::WorldEntities,
};

/// Records the M10 requests the runtime hands to the network side.
#[derive(Default)]
struct Port(Rc<RefCell<Vec<Request>>>);

impl SessionPort for Port {
    fn connect(&mut self, _: SessionRole, _: &str, _: u16) -> Result<(), SessionError> {
        Ok(())
    }

    fn send(&mut self, _: SessionRole, _: FrontMessage) -> Result<(), SessionError> {
        Ok(())
    }

    fn close(&mut self, _: SessionRole) {}

    fn poll(&mut self) -> Option<SessionEvent> {
        None
    }

    fn send_m10(&mut self, message: Request) -> Result<(), SessionError> {
        self.0.borrow_mut().push(message);
        Ok(())
    }
}

const OWN: u32 = 1;

pub(super) fn character() -> CharacterState {
    CharacterState {
        summary: CharacterSummary {
            id: 1,
            name: "Player".into(),
            nation: 1,
            race: 1,
            class: 1,
            level: 1,
            zone: 14,
            appearance: vec![],
            equipment: vec![],
        },
        hp: 10,
        hp_max: 10,
        mp: 0,
        mp_max: 0,
        stats: vec![],
        experience: 0,
        experience_next: 0,
        flags: 0,
        social: None,
    }
}

/// A runtime in the world with the given helper and journal profile files and client tables (TOML rows).
pub(super) fn front(
    helper: &str,
    journal: &str,
    tables: &[(&str, &str)],
) -> (FrontRuntime, Rc<RefCell<Vec<Request>>>) {
    front_with(helper, journal, tables, &[], "")
}

/// As [`front`], with registered windows (name, layout children under a 400 × 300 root) and English strings
/// (TOML `'id'='text'` lines).
pub(super) fn front_with(
    helper: &str,
    journal: &str,
    tables: &[(&str, &str)],
    windows: &[(&str, &str)],
    strings: &str,
) -> (FrontRuntime, Rc<RefCell<Vec<Request>>>) {
    front_parts(helper, journal, &[], tables, windows, strings)
}

/// As [`front`], with a companions profile file (`profile/ui/companions.toml`) as well.
fn front_companions(
    helper: &str,
    companions: &str,
    tables: &[(&str, &str)],
) -> (FrontRuntime, Rc<RefCell<Vec<Request>>>) {
    front_parts(
        helper,
        "",
        &[("companions_ui", "profile/ui/companions.toml", companions)],
        tables,
        &[],
        "",
    )
}

/// As [`front_with`], with further profile parts: (part, file, contents).
pub(super) fn front_parts(
    helper: &str,
    journal: &str,
    extra: &[(&str, &str, &str)],
    tables: &[(&str, &str)],
    windows: &[(&str, &str)],
    strings: &str,
) -> (FrontRuntime, Rc<RefCell<Vec<Request>>>) {
    front_registry(helper, journal, extra, tables, windows, &[], strings)
}

/// As [`front_parts`], with further registry lines for some windows: (window, TOML lines).
pub(super) fn front_registry(
    helper: &str,
    journal: &str,
    extra: &[(&str, &str, &str)],
    tables: &[(&str, &str)],
    windows: &[(&str, &str)],
    registry_lines: &[(&str, &str)],
    strings: &str,
) -> (FrontRuntime, Rc<RefCell<Vec<Request>>>) {
    let schema = engine_tables().unwrap();
    let registry: String = windows
        .iter()
        .map(|(name, _)| {
            let lines: String = registry_lines
                .iter()
                .filter(|(window, _)| window == name)
                .map(|(_, lines)| format!("{lines}\n"))
                .collect();
            format!("[{name}]\nlayout='ui/{name}.cslayout'\n{lines}")
        })
        .collect();
    let parts: String = extra.iter().map(|(part, _, _)| format!(",'{part}'")).collect();
    let mut source = MemorySource::new()
        .with(
            MANIFEST_ID,
            format!(
                "name='helper-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\n\
                 values=['helper_ui','quests_party_ui'{parts}]"
            ),
        )
        .with("profile/ui/helper.toml", helper)
        .with("profile/ui/quests_party.toml", journal)
        .with(cs_formats::layout::registry::ASSET_ID, registry);
    for (_, file, contents) in extra {
        source = source.with(*file, *contents);
    }
    let profile = Profile::load(&source, &profile_schema().unwrap(), &schema).unwrap();
    let mut content = FrontContent::empty(profile.clone()).unwrap();
    for (name, children) in windows {
        let layout = format!(
            "format=1\ndesign_size=[800,600]\n[root]\nid='root'\nkind='window'\nrect=[0,0,400,300]\n{children}"
        );
        content.layouts.insert(
            format!("ui/{name}.cslayout"),
            cs_formats::layout::read(layout.as_bytes()).unwrap(),
        );
    }
    if !strings.is_empty() {
        use cs_formats::strings;
        let parsed = strings::parse_source("en", "fx", strings.as_bytes()).unwrap();
        let mut catalog = cs_formats::strings::Catalog::new("en").unwrap();
        catalog
            .insert("strings/en/fx.csstr", strings::write(&parsed).unwrap())
            .unwrap();
        content.strings = std::sync::Arc::new(catalog);
    }
    for (name, rows) in tables {
        let table = schema.get(name).unwrap();
        let compiled = source::compile_with_schema(
            table,
            &format!("tables/{name}.toml"),
            rows.as_bytes(),
            &|_: &str, _: KeyRef<'_>| Lookup::Found,
            &Default::default(),
        )
        .unwrap();
        content.tables.insert(
            (*name).to_owned(),
            Table::from_bytes_expecting(&compiled.bytes, table).unwrap(),
        );
    }
    let port = Port::default();
    let sent = Rc::clone(&port.0);
    let mut front = FrontRuntime::new(FrontOptions::default(), profile, Ok(content), Box::new(port)).unwrap();
    front.screen = Screen::World;
    front.world_connected = true;
    front.player = Some(WorldPlayer {
        zone: 14,
        position: [0.0; 3],
        heading: 0.0,
        time_of_day: 12.0,
        tick: 0,
        tick_rate: 20,
        character: Box::new(character()),
    });
    let mut world = WorldEntities::new(&front.content.profile, 14);
    let enter = ServerMessage::EnterWorld {
        zone: 14,
        position: [0.0; 3],
        heading: 0.0,
        character: Box::new(CharState::from(character())),
        tick: 0,
        tick_rate: 20,
        time_of_day: 12.0,
        entity: OWN,
    };
    world.observe(&enter, &front.content, 0.0);
    world.observe(&ServerMessage::ZoneEntered { zone: 14 }, &front.content, 0.0);
    front.world_entities = Some(world);
    (front, sent)
}

fn spawn(front: &mut FrontRuntime, id: u32, kind: EntityKind) {
    let message = ServerMessage::EntitySpawn {
        id,
        kind,
        template: 7,
        name: format!("Entity {id}"),
        position: [1.0, 0.0, 1.0],
        heading: 0.0,
        nation: 1,
        level: 1,
        hp_pct: if id == 3 { 0 } else { 100 },
        state: 0,
        appearance: vec![],
        equipment: vec![],
        zone_object: None,
        form: None,
        player: (kind == EntityKind::Player).then_some(SpawnPlayer { race: 1, class: 1 }),
        wear: None,
        social: (kind == EntityKind::Player).then_some(SocialTag {
            clan: None,
            mark: 0,
            room: None,
        }),
        standing: None,
        companion: None,
        reach_radius: None,
        arrival: None,
        npc_type: None,
    };
    let content = &front.content;
    let world = front.world_entities.as_mut().unwrap();
    world.observe(&message, content, 0.0);
    assert!(world.store.get(id).is_some(), "entity {id} spawned");
}

fn queued(front: &FrontRuntime) -> Vec<String> {
    front.queued_helper_events()
}

const MESSAGES: &str = "
[[row]]
id=1
event='zone_enter'
key=16
speaker='popup'
text='fixture.one'
time=1.0
priority=1
[[row]]
id=2
event='fixture_arrival'
speaker='popup'
text='fixture.two'
time=1.0
priority=1
[[row]]
id=3
event='money_bonus'
key=4
speaker='popup'
text='fixture.three'
time=1.0
priority=1
[[row]]
id=4
event='experience_bonus'
key=6
speaker='popup'
text='fixture.four'
time=1.0
priority=1
[[row]]
id=5
event='experience_bonus'
key=7
speaker='popup'
text='fixture.five'
time=1.0
priority=1
";

#[test]
fn hlp_024_readiness_follows_the_first_quest_list_and_is_never_reversed() {
    let (mut front, _) = front("", "[nqp.helper]\nrequires={quest=5,status='active'}", &[]);
    let record = |status| QuestRecord {
        quest: 5,
        status,
        step: 1,
        variant: 0,
        counters: vec![],
        completions: 0,
        completed_at: None,
    };
    assert!(!front.nqp_helper_allowed());
    front.observe_nqp(&ServerMessage::QuestList {
        part: 0,
        parts: 1,
        records: vec![record(QuestStatus::Available)],
    });
    assert!(!front.nqp.helper_ready);
    front.observe_nqp(&ServerMessage::QuestUpdate {
        record: record(QuestStatus::Active),
        deleted: false,
        reason: QuestUpdateReason::Start,
    });
    assert!(front.nqp.helper_ready);
    // Completing the quest no longer meets `requires`, but readiness stays for the session.
    front.observe_nqp(&ServerMessage::QuestUpdate {
        record: record(QuestStatus::Done),
        deleted: false,
        reason: QuestUpdateReason::Complete,
    });
    assert!(front.nqp.helper_ready);
    assert!(front.nqp_helper_allowed());
}

/// HLP-024 with NQP-048 and NQS-051: a first login with no record of the required quest gets an empty `QuestList`,
/// then the server starts that quest itself (`auto_offer = start`, `QuestUpdate start`, `active`) and its start
/// event sets it `done` (`QuestUpdate set`; Q-1140). The helper is locked until that last update and ready after it,
/// alike for the task bar's `helper_locked` and `helper_ready` terms and for the journal.
#[test]
fn hlp_024_first_login_start_then_set_done_makes_the_helper_ready() {
    let (mut front, _) = front("", "[nqp.helper]\nrequires={quest=91,status='done'}", &[]);
    let update = |status, reason| ServerMessage::QuestUpdate {
        record: QuestRecord {
            quest: 91,
            status,
            step: 1,
            variant: 0,
            counters: vec![],
            completions: 0,
            completed_at: None,
        },
        deleted: false,
        reason,
    };
    let terms = |front: &FrontRuntime| {
        let player = front.hud_player();
        (
            player.matches("helper_locked"),
            player.matches("helper_ready"),
            front.nqp_helper_allowed(),
        )
    };
    front.observe_nqp(&ServerMessage::QuestList {
        part: 0,
        parts: 1,
        records: vec![],
    });
    assert_eq!(terms(&front), (true, false, false));
    front.observe_nqp(&update(QuestStatus::Active, QuestUpdateReason::Start));
    assert_eq!(terms(&front), (true, false, false));
    front.observe_nqp(&update(QuestStatus::Done, QuestUpdateReason::Set));
    assert_eq!(terms(&front), (false, true, true));
    assert!(front.nqp.helper_ready);
}

#[test]
fn hlp_085_recommend_sends_the_selected_player_only() {
    let (mut front, sent) = front("", "", &[]);
    front.world_entities = Some(WorldEntities::new(&front.content.profile, 14));
    assert!(front.helper_server_action("recommend"));
    assert!(sent.borrow().is_empty());
    spawn(&mut front, 2, EntityKind::Npc);
    spawn(&mut front, 3, EntityKind::Player);
    front.world_entities.as_mut().unwrap().selected = Some(2);
    assert!(front.helper_server_action("recommend"));
    assert!(sent.borrow().is_empty());
    // A selected player, here a dead one, is recommended.
    front.world_entities.as_mut().unwrap().selected = Some(3);
    assert!(front.helper_server_action("recommend"));
    assert_eq!(*sent.borrow(), [Request::Recommend { target: 3 }]);
}

#[test]
fn hlp_090_a_matching_zone_row_replaces_zone_enter_and_may_clear_the_queue() {
    let helper = "[hlp.events]\nzones=[{zones=[15],nations=[1],event='fixture_arrival',clear=true},\
                  {zones=[16],nations=[2],event='fixture_arrival'}]";
    let (mut front, _) = front(helper, "", &[("helper_messages", MESSAGES)]);
    front.nqp.helper_zone = Some(14);
    front.enqueue_helper_event("money_bonus", Some(4));
    assert_eq!(queued(&front), ["money_bonus"]);
    let change = |zone| ServerMessage::ZoneChange {
        zone,
        position: [0.0; 3],
        heading: 0.0,
    };
    // A change to the same zone raises nothing.
    front.observe_nqp(&change(14));
    assert_eq!(front.nqp.zone_event, None);
    // A new zone raises its event on entry: `clear` empties the queue first, and the row's event
    // replaces `zone_enter`.
    front.observe_nqp(&change(15));
    assert_eq!(front.nqp.zone_event, Some(15));
    front.enqueue_helper_event("money_bonus", Some(4));
    front.enter_nqp();
    assert_eq!(queued(&front), ["fixture_arrival"]);
    // Another nation's row does not match: `zone_enter` is raised.
    front.raise_nqp_zone_event(16);
    assert_eq!(queued(&front), ["fixture_arrival", "zone_enter"]);
}

#[test]
fn hlp_092_own_bonus_messages_raise_the_matching_row_with_its_key() {
    let helper = "[hlp.events]\nmoney_bonus=[{times=3,event='money_bonus',key=4}]\n\
                  experience_bonus=[{times=2,event='experience_bonus',key=7},{times=4,event='experience_bonus',key=6}]";
    let (mut front, _) = front(helper, "", &[("helper_messages", MESSAGES)]);
    // Another entity's bonus and an unmatched multiplier raise nothing.
    front.helper_observe(&ServerMessage::MoneyBonus { id: 9, times: 3 });
    front.helper_observe(&ServerMessage::ExperienceBonus { id: OWN, times: 5 });
    assert!(queued(&front).is_empty());
    front.helper_observe(&ServerMessage::ExperienceBonus { id: OWN, times: 4 });
    front.helper_observe(&ServerMessage::MoneyBonus { id: OWN, times: 3 });
    assert_eq!(queued(&front), ["experience_bonus", "money_bonus"]);
    assert_eq!(front.queued_helper_messages(), [4, 3]);
}

#[test]
fn fam_090_familiar_helper_events_are_not_raised_without_an_own_familiar() {
    // A zone row may name a familiar event; without an own familiar it is not raised.
    let helper = "[hlp.events]\nzones=[{zones=[15],nations=[1],event='familiar_idle'},\
                  {zones=[16],nations=[1],event='fixture_arrival'}]";
    let messages = format!(
        "{MESSAGES}[[row]]\nid=6\nevent='familiar_idle'\nspeaker='popup'\ntext='fixture.six'\ntime=1.0\npriority=1\n"
    );
    let (mut front, _) = front(helper, "", &[("helper_messages", &messages)]);
    front.raise_nqp_zone_event(15);
    assert!(queued(&front).is_empty());
    front.raise_nqp_zone_event(16);
    assert_eq!(queued(&front), ["fixture_arrival"]);
    let character = CharState::from(character());
    let hud = crate::hud::Hud::new(&front.content.profile, &character, 14, 0);
    front.hud = Some(Box::new(hud));
    front.raise_nqp_zone_event(15);
    assert_eq!(queued(&front), ["fixture_arrival"]);
    // With an own familiar it is.
    front.hud.as_mut().unwrap().items.familiars.own = Some(9);
    front.raise_nqp_zone_event(15);
    assert_eq!(queued(&front), ["fixture_arrival", "familiar_idle"]);
}

#[test]
fn fam_090_the_familiar_event_list_is_the_gated_set_not_a_filter() {
    // Q-1571: `fam.helper.events` names the events withheld without an own familiar; a FAM-092 event it
    // leaves out is still raised, with or without a familiar.
    let messages = format!(
        "{MESSAGES}[[row]]\nid=6\nevent='familiar_idle'\nspeaker='popup'\ntext='fixture.six'\ntime=1.0\npriority=1\n\
         [[row]]\nid=7\nevent='familiar_fed'\nspeaker='popup'\ntext='fixture.seven'\ntime=1.0\npriority=1\n"
    );
    let companions = "[fam.helper]\nevents=['familiar_idle']";
    let (mut front, _) = front_companions("", companions, &[("helper_messages", &messages)]);
    let character = CharState::from(character());
    let hud = crate::hud::Hud::new(&front.content.profile, &character, 14, 0);
    front.hud = Some(Box::new(hud));
    // Without an own familiar: the listed event is withheld, the unlisted one is raised.
    front.familiar_event("familiar_idle");
    front.familiar_event("familiar_fed");
    assert_eq!(queued(&front), ["familiar_fed"]);
    // With an own familiar both are raised.
    front.hud.as_mut().unwrap().items.familiars.own = Some(9);
    front.familiar_event("familiar_idle");
    assert_eq!(queued(&front), ["familiar_fed", "familiar_idle"]);
}

#[test]
fn nqp_024_popup_portrait_shows_first_then_second_for_one_frame_each() {
    let messages = "
[[row]]
id=1
event='fixture_two'
speaker='popup'
portraits=[{nation=1,portrait=3}]
text='fx.one'
time=5.0
priority=1
[[row]]
id=2
event='fixture_one'
speaker='popup'
portraits=[{nation=1,portrait=4}]
text='fx.one'
time=5.0
priority=1
";
    let portraits = "
[[row]]
id=3
first='tex/portrait-first.ktx2'
second='tex/portrait-second.ktx2'
[[row]]
id=4
first='tex/portrait-only.ktx2'
";
    let popup = "[[root.children]]\nid='img_npc'\nkind='image'\nrect=[0,0,40,40]\n\
                 [[root.children]]\nid='txt_talk'\nkind='text'\nrect=[50,0,300,40]\nfont={role='ui',size=12}\n";
    let (mut front, _) = front_with(
        "",
        "[nqp.dialogue]\nportrait_frame=0.25",
        &[("helper_messages", messages), ("portraits", portraits)],
        &[("quest_popup", popup)],
        "'fx.one'='Hello'",
    );
    front.ui.windows.create("quest_popup", 1).unwrap();
    let shown = |front: &FrontRuntime| {
        let id = front.ui.windows.named_window("quest_popup")?;
        let tree = &front.ui.windows.window(id)?.tree;
        let node = tree.node(tree.find(["img_npc"])?)?;
        match &node.kind {
            NodeKind::Image { texture, .. } if !node.hidden => texture.clone(),
            _ => None,
        }
    };
    let at = |front: &mut FrontRuntime, now: f64| {
        front.time.now = now;
        front.advance_nqp_dialogue();
        shown(front)
    };
    let first = Some("tex/portrait-first.ktx2".to_owned());
    let second = Some("tex/portrait-second.ktx2".to_owned());
    front.enqueue_helper_event("fixture_two", None);
    // The popup opens on `first`; `second` takes the next frame of `nqp.dialogue.portrait_frame`.
    assert_eq!(at(&mut front, 10.0), first);
    assert_eq!(at(&mut front, 10.2), first);
    assert_eq!(at(&mut front, 10.3), second);
    assert_eq!(at(&mut front, 10.45), second);
    // Without `second` the portrait stays on `first`.
    front.close_quest_popup();
    front.enqueue_helper_event("fixture_one", None);
    let only = Some("tex/portrait-only.ktx2".to_owned());
    for now in [20.0, 20.3, 20.45] {
        assert_eq!(at(&mut front, now), only, "at {now}");
    }
}

#[test]
fn nqp_024_an_animated_portrait_image_shows_the_portrait_in_every_frame() {
    // Q-1788: an animated `img_npc` draws its child images as frames (LAY-002), so the portrait goes to each
    // frame, which keeps its own texture coordinates; the authored frame textures are not drawn.
    let messages = "[[row]]\nid=1\nevent='fixture_two'\nspeaker='popup'\nportraits=[{nation=1,portrait=3}]\n\
                    text='fx.one'\ntime=5.0\npriority=1\n";
    let portraits = "[[row]]\nid=3\nfirst='tex/portrait-first.ktx2'\nsecond='tex/portrait-second.ktx2'\n";
    let popup = "[[root.children]]\nid='img_npc'\nkind='image'\nrect=[0,0,40,40]\nanimated=true\nfps=0.5\n\
                 [[root.children.children]]\nid='frame_a'\nkind='image'\nrect=[0,0,40,40]\n\
                 texture='tex/authored-a.ktx2'\nuv=[0,0,40,40]\n\
                 [[root.children.children]]\nid='frame_b'\nkind='image'\nrect=[0,0,40,40]\n\
                 texture='tex/authored-b.ktx2'\nuv=[40,0,80,40]\n\
                 [[root.children]]\nid='txt_talk'\nkind='text'\nrect=[50,0,300,40]\nfont={role='ui',size=12}\n";
    let (mut front, _) = front_with(
        "",
        "[nqp.dialogue]\nportrait_frame=0.25",
        &[("helper_messages", messages), ("portraits", portraits)],
        &[("quest_popup", popup)],
        "'fx.one'='Hello'",
    );
    front.ui.windows.create("quest_popup", 1).unwrap();
    // The image is shown, and each frame (texture, uv) as the animation would draw it.
    let frames = |front: &FrontRuntime| {
        let id = front.ui.windows.named_window("quest_popup").unwrap();
        let tree = &front.ui.windows.window(id).unwrap().tree;
        let image = tree.node(tree.find(["img_npc"]).unwrap()).unwrap();
        let frames: Vec<_> = image
            .children()
            .iter()
            .map(|&child| match &tree.node(child).unwrap().kind {
                NodeKind::Image { texture, uv, .. } => (texture.clone(), *uv),
                _ => unreachable!(),
            })
            .collect();
        (!image.hidden, frames)
    };
    let at = |front: &mut FrontRuntime, now: f64| {
        front.time.now = now;
        front.advance_nqp_dialogue();
        frames(front)
    };
    let both = |asset: &str| {
        (
            true,
            vec![
                (Some(asset.to_owned()), [0.0, 0.0, 40.0, 40.0]),
                (Some(asset.to_owned()), [40.0, 0.0, 80.0, 40.0]),
            ],
        )
    };
    front.enqueue_helper_event("fixture_two", None);
    assert_eq!(at(&mut front, 10.0), both("tex/portrait-first.ktx2"));
    assert_eq!(at(&mut front, 10.3), both("tex/portrait-second.ktx2"));
    assert_eq!(at(&mut front, 10.6), both("tex/portrait-first.ktx2"));
}

#[test]
fn nqp_024_a_plain_portrait_image_keeps_its_own_texture_binding() {
    // A non-animated `img_npc` shows the portrait itself; its child images are left as authored.
    let messages = "[[row]]\nid=1\nevent='fixture_one'\nspeaker='popup'\nportraits=[{nation=1,portrait=4}]\n\
                    text='fx.one'\ntime=5.0\npriority=1\n";
    let portraits = "[[row]]\nid=4\nfirst='tex/portrait-only.ktx2'\n";
    let popup = "[[root.children]]\nid='img_npc'\nkind='image'\nrect=[0,0,40,40]\n\
                 texture='tex/authored-plain.ktx2'\nuv=[0,0,40,40]\n\
                 [[root.children.children]]\nid='frame_a'\nkind='image'\nrect=[0,0,8,8]\n\
                 texture='tex/authored-overlay.ktx2'\n\
                 [[root.children]]\nid='txt_talk'\nkind='text'\nrect=[50,0,300,40]\nfont={role='ui',size=12}\n";
    let (mut front, _) = front_with(
        "",
        "",
        &[("helper_messages", messages), ("portraits", portraits)],
        &[("quest_popup", popup)],
        "'fx.one'='Hello'",
    );
    front.ui.windows.create("quest_popup", 1).unwrap();
    front.time.now = 10.0;
    front.enqueue_helper_event("fixture_one", None);
    front.advance_nqp_dialogue();
    let id = front.ui.windows.named_window("quest_popup").unwrap();
    let tree = &front.ui.windows.window(id).unwrap().tree;
    let texture = |path: &str| {
        let node = tree.node(tree.find([path]).unwrap()).unwrap();
        match &node.kind {
            NodeKind::Image { texture, uv, .. } => (!node.hidden, texture.clone(), *uv),
            _ => unreachable!(),
        }
    };
    assert_eq!(
        texture("img_npc"),
        (
            true,
            Some("tex/portrait-only.ktx2".to_owned()),
            [0.0, 0.0, 40.0, 40.0]
        )
    );
    let frame = tree.find(["img_npc", "frame_a"]).unwrap();
    assert!(matches!(
        &tree.node(frame).unwrap().kind,
        NodeKind::Image { texture: Some(texture), .. } if texture == "tex/authored-overlay.ktx2"
    ));
}

#[test]
fn uis_023_the_engine_shown_popup_hides_no_window_and_keeps_focus() {
    // Q-1787: a helper message shows `quest_popup` without UIS-023 opening steps (1) and (3); an open
    // `hides_others` window stays open and focused, and the popup still goes in front by `always_on_top`.
    use cs_formats::layout::WindowStyle;
    let messages =
        "[[row]]\nid=1\nevent='fixture_one'\nspeaker='popup'\ntext='fx.one'\ntime=5.0\npriority=1\n";
    let popup =
        "[[root.children]]\nid='txt_talk'\nkind='text'\nrect=[50,0,300,40]\nfont={role='ui',size=12}\n";
    let service =
        "[[root.children]]\nid='txt_body'\nkind='text'\nrect=[0,0,100,20]\nfont={role='ui',size=12}\n";
    let (mut front, _) = front_with(
        "",
        "",
        &[("helper_messages", messages)],
        &[("quest_popup", popup), ("fixture_service", service)],
        "'fx.one'='Hello'",
    );
    let popup = front.ui.windows.create("quest_popup", 1).unwrap();
    let service = front.ui.windows.create("fixture_service", 1).unwrap();
    front
        .ui
        .windows
        .add_layout_style(service, WindowStyle::HidesOthers);
    front.ui.windows.add_layout_style(popup, WindowStyle::AlwaysOnTop);
    assert!(front.ui.windows.show(service, true));
    assert_eq!(front.ui.windows.focused(), Some(service));
    front.time.now = 10.0;
    front.enqueue_helper_event("fixture_one", None);
    front.advance_nqp_dialogue();
    assert!(front.quest_popup_open());
    let visible: Vec<_> = front.ui.windows.visible().map(|(id, _)| id).collect();
    assert_eq!(visible, [popup, service]);
    assert_eq!(front.ui.windows.focused(), Some(service));
}

#[test]
fn nqp_091_every_named_string_has_an_english_default_with_an_empty_profile() {
    let (front, _) = front("", "", &[]);
    let codes = |prefix: &str, codes: &[&str]| {
        codes
            .iter()
            .map(|code| format!("{prefix}.{code}"))
            .collect::<Vec<_>>()
    };
    let mut quests: Vec<String> = [
        "quests.menu.previous",
        "quests.menu.next",
        "quests.more",
        "quests.suffix_active",
        "quests.suffix_ready",
        "quests.pick_first",
        "quests.progress.title",
        "quests.progress.kill",
        "quests.progress.item",
        "quests.progress.items_done",
        "quests.progress.kills_done",
        "quests.journal.count",
        "quests.guide.too_high",
        "quests.guide.page",
        "quests.guide.level",
        "quests.tracker.full",
        "quests.help.none",
        "warp.no_money",
        "warp.levels",
        "reset.result.equipped",
    ]
    .map(str::to_owned)
    .to_vec();
    quests.extend(codes(
        "quests.reward",
        &[
            "money",
            "experience",
            "stat_points",
            "skill_points",
            "national_points",
        ],
    ));
    quests.extend(codes(
        "quests.result",
        &[
            "not_allowed",
            "wrong_state",
            "requirements",
            "level",
            "class",
            "nation",
            "too_far",
            "too_many",
            "cooldown",
            "choose",
            "too_heavy",
            "no_space",
            "money_limit",
            "failed",
            "other",
        ],
    ));
    quests.extend(codes(
        "reset.result",
        &[
            "ok",
            "not_enough_money",
            "nothing_to_reset",
            "equipped",
            "level",
            "class",
            "price_changed",
            "too_far",
            "other",
        ],
    ));
    quests.extend(codes(
        "warp.result",
        &[
            "ok",
            "level",
            "level_range",
            "money",
            "nation",
            "war",
            "siege",
            "points",
            "not_allowed",
            "closed",
            "busy",
            "cooldown",
            "too_far",
            "full",
            "other",
        ],
    ));
    let missing: Vec<_> = quests
        .iter()
        .filter(|id| {
            let text = front.nqp_text(id, &[]);
            // A string the catalog lacks shows as `[id]`.
            text.is_empty() || text.contains(id.as_str())
        })
        .collect();
    assert!(missing.is_empty(), "no English default: {missing:?}");

    // Party keys fall back to a generic failure line; each named key has its own text.
    let generic = front.party_text("party.fixture.unknown", &[]);
    let mut party: Vec<String> = [
        "party.blocked_self",
        "party.block.on",
        "party.block.off",
        "party.board.all",
        "party.board.ask_busy",
        "party.board.asked",
        "party.board.ask_sent",
        "party.board.confirm_remove",
        "party.board.declined",
        "party.board.levels",
        "party.board.members",
        "party.board.no_auto",
        "party.board.parties",
        "party.board.seekers",
        "party.board.too_long",
        "party.board.zone_other",
        "party.confirm_disband",
        "party.confirm_kick",
        "party.confirm_leave",
        "party.invited",
        "party.invite_failed",
        "party.invite_sent",
        "party.joined",
        "party.locked",
        "party.new_leader",
        "party.no_target",
        "party.sign.recruiting",
        "party.sign.seeking",
    ]
    .map(str::to_owned)
    .to_vec();
    party.extend(codes(
        "party.board.result",
        &["register", "update", "remove", "removed"],
    ));
    party.extend(codes("party.removed", &["left", "kicked", "zone", "offline"]));
    party.extend(codes(
        "party.member_removed",
        &["left", "kicked", "zone", "offline"],
    ));
    party.extend(codes(
        "party.disbanded",
        &["leader", "too_few", "leader_left", "gm"],
    ));
    let party_codes = [
        "declined",
        "blocked",
        "timeout",
        "self",
        "not_found",
        "busy",
        "pending",
        "full",
        "level",
        "nation",
        "zone",
        "region",
        "not_leader",
        "not_member",
        "not_allowed",
        "clan",
        "clan_zone",
    ];
    party.extend(codes("party.result", &party_codes));
    party.extend(codes("party.refused", &party_codes));
    let missing: Vec<_> = party
        .iter()
        .filter(|id| {
            let text = front.party_text(id, &[]);
            text.is_empty() || text.contains(id.as_str()) || text == generic
        })
        .collect();
    assert!(missing.is_empty(), "no English default: {missing:?}");
}

/// Q-1805 (REF-020A): a replay's start party forms with NQP-066's recruit opening held: reaching `recruit_at` while
/// the hold is on opens no party dialog and sends no board query. Once released, a member who joins during the steps
/// opens it as usual.
#[cfg(feature = "dev")]
#[test]
fn q1805_the_start_party_forms_without_the_recruit_opening() {
    use crate::session::npc::{Member, PartyLootMode};
    let member = |id: u64, name: &str, leader: bool| ServerMessage::PartyMember {
        member: Member {
            id,
            entity: None,
            name: name.into(),
            leader,
            level: 9,
            class: 1,
            race: 1,
            nation: 1,
            hp: 80,
            hp_max: 100,
            mp: 20,
            mp_max: 40,
            zone: 14,
            online: true,
        },
    };
    let queries = |sent: &Rc<RefCell<Vec<Request>>>| {
        sent.borrow()
            .iter()
            .filter(|request| matches!(request, Request::BoardQuery { .. }))
            .count()
    };
    for (recruit_at, held) in [(2, false), (2, true), (3, true)] {
        let (mut front, sent) = front("", &format!("[nqp.party]\nrecruit_at = {recruit_at}\n"), &[]);
        front.hold_replay_recruit(held);
        front.observe_party(&ServerMessage::PartyInfo {
            party: 8,
            leader: 1,
            loot: PartyLootMode::Taker,
            max_size: 8,
        });
        front.observe_party(&member(1, "Player", true));
        front.observe_party(&member(70, "Scout", false));
        assert_eq!(front.hud_party().0, 2);
        assert_eq!(
            queries(&sent),
            usize::from(!held),
            "recruit_at {recruit_at}, held {held}: the start party opens the board only without the hold"
        );
        if recruit_at == 3 {
            // The start's party is whole; a member joining during the steps opens the board.
            front.hold_replay_recruit(false);
            front.observe_party(&member(71, "Courier", false));
            assert_eq!(
                queries(&sent),
                1,
                "a member joining after the start opens the board"
            );
        }
    }
}

/// Applies a world message to the entity store, the HUD and the party runtime, as the session does.
fn receive(front: &mut FrontRuntime, message: &ServerMessage) {
    let content = &front.content;
    if let Some(world) = front.world_entities.as_mut() {
        world.observe(message, content, 0.0);
    }
    front.observe_hud(message, None);
    front.observe_nqp(message);
}

/// HLP-020 (Q-1840): the task-bar terms `in_party` (state bit 10) and `party_leader` (bit 9) follow the player's party
/// changes. Each frame's HUD pass shows or hides the buttons after joining as a member, taking the lead, leaving and a
/// disband, with no entry, posture or helper change in between.
#[test]
fn hlp_020_party_terms_follow_party_changes() {
    use crate::session::{
        messages::state_bits::{IN_PARTY, PARTY_LEADER},
        npc::{Member, PartyDisbandedReason, PartyLootMode, PartyRemovedReason},
    };
    let button = |id: &str, x: u32| {
        format!(
            "[[root.children]]\nid='{id}'\nkind='button'\nrect=[{x},0,{},20]\n",
            x + 20
        )
    };
    let layout = [button("btn_00", 0), button("btn_01", 20), button("btn_02", 40)].concat();
    let (mut front, _) = front_parts(
        "",
        "",
        &[(
            "hud",
            "profile/hud.toml",
            "taskbar.buttons=[{control='btn_00',action='none',show_when='party_leader'},\
             {control='btn_01',action='none',show_when=['in_party']},{control='btn_02',action='none'}]",
        )],
        &[],
        &[("task_bar", &layout)],
        "",
    );
    front.enter_hud();
    // (leader button, member button) after one frame's HUD pass; the third button has no condition and always shows.
    let shown = |front: &mut FrontRuntime| {
        front.hud_before_input();
        let hud = front.hud.as_ref().unwrap();
        let tree = hud
            .windows
            .tree(&front.ui.windows, cs_profile::engine::hud::WindowRole::TaskBar)
            .unwrap();
        let [leader, member, plain] =
            ["btn_00", "btn_01", "btn_02"].map(|id| !tree.node(tree.find([id]).unwrap()).unwrap().hidden);
        assert!(plain, "a button without show_when shows");
        (leader, member)
    };
    let member = |id: u64, leader: bool| ServerMessage::PartyMember {
        member: Member {
            id,
            entity: None,
            name: format!("Member {id}"),
            leader,
            level: 1,
            class: 1,
            race: 1,
            nation: 1,
            hp: 10,
            hp_max: 10,
            mp: 0,
            mp_max: 0,
            zone: 14,
            online: true,
        },
    };
    let state = |state| ServerMessage::EntityState {
        id: OWN,
        hp_pct: 100,
        state,
    };
    let join = |front: &mut FrontRuntime, leader: u64, bits| {
        receive(
            front,
            &ServerMessage::PartyInfo {
                party: 4,
                leader,
                loot: PartyLootMode::Taker,
                max_size: 8,
            },
        );
        receive(front, &member(leader, true));
        receive(front, &member(if leader == 1 { 2 } else { 1 }, false));
        receive(front, &state(bits));
    };
    assert_eq!(shown(&mut front), (false, false), "solo");
    join(&mut front, 2, IN_PARTY);
    assert_eq!(shown(&mut front), (false, true), "a member");
    receive(&mut front, &ServerMessage::PartyLeader { member: 1 });
    receive(&mut front, &state(IN_PARTY | PARTY_LEADER));
    assert_eq!(shown(&mut front), (true, true), "the leader");
    receive(
        &mut front,
        &ServerMessage::PartyRemoved {
            member: 1,
            reason: PartyRemovedReason::Left,
        },
    );
    receive(&mut front, &state(0));
    assert_eq!(shown(&mut front), (false, false), "after leaving");
    join(&mut front, 1, IN_PARTY | PARTY_LEADER);
    assert_eq!(shown(&mut front), (true, true), "the leader of a new party");
    receive(
        &mut front,
        &ServerMessage::PartyDisbanded {
            reason: PartyDisbandedReason::Leader,
        },
    );
    receive(&mut front, &state(0));
    assert_eq!(shown(&mut front), (false, false), "after a disband");
    // Q-2675: a party ended with its event room clears the same way and prints no line.
    join(&mut front, 1, IN_PARTY | PARTY_LEADER);
    let lines = |front: &FrontRuntime| front.hud.as_ref().unwrap().chat_lines(true).count();
    let before = lines(&front);
    receive(
        &mut front,
        &ServerMessage::PartyDisbanded {
            reason: PartyDisbandedReason::EventOver,
        },
    );
    receive(&mut front, &state(0));
    assert_eq!(shown(&mut front), (false, false), "after an event room's disband");
    assert_eq!(lines(&front), before, "event_over prints nothing");
}

/// HLP-020 (Q-2057): `running` and `walking` follow the gait, and `party_invite_shown` (in no party, or leading one
/// with a player selected who is not in it) and its negation `party_button_shown` follow party and selection changes.
/// Each frame's HUD pass shows or hides the buttons with no entry, posture or helper change in between.
#[test]
fn hlp_020_gait_and_party_button_terms_follow_gait_party_and_selection() {
    use cs_profile::engine::hud::{Action, WindowRole};

    use crate::{
        session::{
            messages::state_bits::{IN_PARTY, PARTY_LEADER},
            npc::{Member, PartyLootMode},
        },
        world::controls::{Entry, WorldControls},
    };
    let button = |id: &str, x: u32| {
        format!(
            "[[root.children]]\nid='{id}'\nkind='button'\nrect=[{x},0,{},20]\n",
            x + 20
        )
    };
    let ids = ["btn_run", "btn_walk", "btn_invite", "btn_disband"];
    let layout: String = ids
        .iter()
        .zip([0, 20, 40, 60])
        .map(|(id, x)| button(id, x))
        .collect();
    let (mut front, _) = front_parts(
        "",
        "",
        &[(
            "hud",
            "profile/hud.toml",
            "taskbar.buttons=[{control='btn_run',action='gait',show_when='running'},\
             {control='btn_walk',action='gait',show_when='walking'},\
             {control='btn_invite',action='server',arg='party_invite_quiet',show_when='party_invite_shown'},\
             {control='btn_disband',action='server',arg='party_button',show_when='party_button_shown'}]",
        )],
        &[],
        &[("task_bar", &layout)],
        "",
    );
    front.enter_hud();
    // (run, walk, invite, disband) shown after one frame's HUD pass.
    let shown = |front: &mut FrontRuntime| {
        front.hud_before_input();
        let hud = front.hud.as_ref().unwrap();
        let tree = hud.windows.tree(&front.ui.windows, WindowRole::TaskBar).unwrap();
        ids.map(|id| !tree.node(tree.find([id]).unwrap()).unwrap().hidden)
    };
    assert_eq!(
        shown(&mut front),
        [false, false, true, false],
        "no gait before the controls"
    );
    let entry = Entry {
        zone: 14,
        position: [0.0; 3],
        heading: 0.0,
        tick: 0,
        tick_rate: 20,
        nation: 1,
    };
    front.world_controls = Some(WorldControls::new(&front.content.profile, entry, 0.0, None));
    let running = front.world_controls.as_ref().unwrap().mover.running;
    let gait = |running: bool| [running, !running];
    assert_eq!(shown(&mut front)[..2], gait(running), "the entry gait");
    front.hud_action(Action::Gait, None);
    assert_eq!(shown(&mut front)[..2], gait(!running), "after the gait button");
    front.hud_action(Action::Gait, None);
    assert_eq!(shown(&mut front)[..2], gait(running), "and back");

    let party = |front: &FrontRuntime| -> [bool; 2] {
        let tree = front
            .hud
            .as_ref()
            .unwrap()
            .windows
            .tree(&front.ui.windows, WindowRole::TaskBar)
            .unwrap();
        ["btn_invite", "btn_disband"].map(|id| !tree.node(tree.find([id]).unwrap()).unwrap().hidden)
    };
    let invite = [true, false];
    let disband = [false, true];
    let member = |id: u64, entity: Option<u32>, leader: bool| ServerMessage::PartyMember {
        member: Member {
            id,
            entity,
            name: format!("Member {id}"),
            leader,
            level: 1,
            class: 1,
            race: 1,
            nation: 1,
            hp: 10,
            hp_max: 10,
            mp: 0,
            mp_max: 0,
            zone: 14,
            online: true,
        },
    };
    let state = |state| ServerMessage::EntityState {
        id: OWN,
        hp_pct: 100,
        state,
    };
    let frame = |front: &mut FrontRuntime| {
        front.hud_before_input();
        party(front)
    };
    spawn(&mut front, 5, EntityKind::Player);
    spawn(&mut front, 6, EntityKind::Player);
    spawn(&mut front, 7, EntityKind::Monster);
    let select =
        |front: &mut FrontRuntime, id: Option<u32>| front.world_entities.as_mut().unwrap().selected = id;
    select(&mut front, Some(5));
    assert_eq!(frame(&mut front), invite, "solo, a player selected");
    select(&mut front, None);
    assert_eq!(frame(&mut front), invite, "solo");

    // A member: the disband button, whatever the selection.
    receive(
        &mut front,
        &ServerMessage::PartyInfo {
            party: 4,
            leader: 2,
            loot: PartyLootMode::Taker,
            max_size: 8,
        },
    );
    receive(&mut front, &member(2, Some(6), true));
    receive(&mut front, &member(1, Some(OWN), false));
    receive(&mut front, &state(IN_PARTY));
    assert_eq!(frame(&mut front), disband, "a member");
    select(&mut front, Some(5));
    assert_eq!(frame(&mut front), disband, "a member, an outsider selected");

    // The leader: the invite button while a player outside the party is selected.
    receive(&mut front, &ServerMessage::PartyLeader { member: 1 });
    receive(&mut front, &state(IN_PARTY | PARTY_LEADER));
    assert_eq!(frame(&mut front), invite, "the leader, an outsider selected");
    select(&mut front, Some(6));
    assert_eq!(frame(&mut front), disband, "the leader, a member selected");
    select(&mut front, Some(OWN));
    assert_eq!(frame(&mut front), disband, "the leader, self selected");
    select(&mut front, Some(7));
    assert_eq!(frame(&mut front), disband, "the leader, a monster selected");
    select(&mut front, None);
    assert_eq!(frame(&mut front), disband, "the leader, nothing selected");
    select(&mut front, Some(5));
    assert_eq!(frame(&mut front), invite, "the leader, the outsider again");
}

/// A runtime whose package's default language is `default` (`profile/strings.toml`), with one strings table per
/// (language, namespace, TOML source), shown in `language`.
fn front_in(default: &str, tables: &[(&str, &str, &str)], language: &str) -> FrontRuntime {
    use cs_formats::strings;
    let profile = format!("default_language='{default}'");
    let (mut front, _) = front_parts(
        "",
        "",
        &[("strings", "profile/strings.toml", profile.as_str())],
        &[],
        &[],
        "",
    );
    let mut catalog = strings::Catalog::new(default).unwrap();
    for (table_language, namespace, source) in tables {
        let parsed = strings::parse_source(table_language, namespace, source.as_bytes()).unwrap();
        catalog
            .insert(
                &format!("strings/{table_language}/{namespace}.csstr"),
                strings::write(&parsed).unwrap(),
            )
            .unwrap();
    }
    front.content.strings = std::sync::Arc::new(catalog);
    front.options.language = language.to_owned();
    front
}

const PACKAGE_EN: &[(&str, &str, &str)] = &[
    ("en", "warp", "warp.result.ok = 'Fixture travel to {name}.'"),
    (
        "en",
        "quests",
        "quests.more = 'Fixture more'\nquests.pick_first = 'Fixture pick'\nquests.help.none = 'Fixture none'",
    ),
    ("en", "reset", "reset.result.ok = 'Fixture reset'"),
];

#[test]
fn str_004_an_empty_language_shows_the_package_string_not_built_in_english() {
    let front = front_in("en", PACKAGE_EN, "");
    let name = [("name", Value::Text("Dock"))];
    assert_eq!(front.nqp_text("warp.result.ok", &name), "Fixture travel to Dock.");
    assert_eq!(front.nqp_text("quests.more", &[]), "Fixture more");
    assert_eq!(front.nqp_text("reset.result.ok", &[]), "Fixture reset");
}

#[test]
fn str_004_a_language_the_package_lacks_shows_its_default_language_string() {
    let front = front_in(
        "fr",
        &[
            ("fr", "warp", "warp.result.ok = 'Default travel to {name}.'"),
            ("fr", "quests", "quests.more = 'Default more'"),
            ("fr", "reset", "reset.result.ok = 'Default reset'"),
        ],
        "xx",
    );
    let name = [("name", Value::Text("Dock"))];
    assert_eq!(front.nqp_text("warp.result.ok", &name), "Default travel to Dock.");
    assert_eq!(front.nqp_text("quests.more", &[]), "Default more");
    assert_eq!(front.nqp_text("reset.result.ok", &[]), "Default reset");
}

#[test]
fn str_004_a_regional_language_the_package_lacks_shows_its_default_language_string() {
    // STR-004 has no base-language step (Q-2517): the package's `en` is skipped for its default `fr`.
    for language in ["en-GB", "en-gb"] {
        let front = front_in(
            "fr",
            &[
                ("fr", "warp", "warp.result.ok = 'Default travel to {name}.'"),
                ("fr", "quests", "quests.pick_first = 'Default pick'"),
                ("en", "warp", "warp.result.ok = 'Base travel to {name}.'"),
                ("en", "quests", "quests.pick_first = 'Base pick'"),
            ],
            language,
        );
        let name = [("name", Value::Text("Dock"))];
        assert_eq!(
            front.nqp_text("warp.result.ok", &name),
            "Default travel to Dock.",
            "{language}"
        );
        assert_eq!(
            front.nqp_text("quests.pick_first", &[]),
            "Default pick",
            "{language}"
        );
    }
}

#[test]
fn str_004_a_string_the_package_lacks_still_shows_built_in_english() {
    for language in ["", "xx", "en-GB", "en"] {
        let front = front_in("en", PACKAGE_EN, language);
        let name = [("name", Value::Text("Dock"))];
        assert_eq!(
            front.nqp_text("warp.result.full", &name),
            "Dock is full.",
            "{language}"
        );
        assert_eq!(front.nqp_text("quests.menu.next", &[]), "Next", "{language}");
        assert_eq!(
            front.nqp_text("reset.result.other", &[]),
            "The stat reset failed.",
            "{language}"
        );
    }
    let front = front_in("en", &PACKAGE_EN[..1], "xx");
    assert_eq!(
        help_text(&front.content, &front.options.language, "quests.help.none"),
        "No matching topics."
    );
}

#[test]
fn str_004_the_help_tab_shows_the_package_string_in_any_language() {
    for language in ["", "xx", "en-GB"] {
        let front = front_in("en", PACKAGE_EN, language);
        assert_eq!(
            help_text(&front.content, &front.options.language, "quests.help.none"),
            "Fixture none",
            "{language}"
        );
    }
}

#[test]
fn str_004_a_result_the_package_defines_in_its_default_language_is_reported() {
    let mut front = front_in(
        "en",
        &[("en", "warp", "warp.result.fixture_gate = 'Fixture gate shut.'")],
        "xx",
    );
    front.nqp_result("warp.result", "fixture_gate", &None, &[], true);
    assert_eq!(
        front.boxes.last().map(|posted| posted.text.as_str()),
        Some("Fixture gate shut.")
    );
}
