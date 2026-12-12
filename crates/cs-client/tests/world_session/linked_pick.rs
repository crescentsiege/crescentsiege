//! ENT-120, INP-051, INP-060, INP-065, ZON-048 through the rendered world: a linked NPC without a look is picked
//! through the triangles its zone object draws, in the scene the client renders (headless GPU).

use std::{path::Path, sync::Arc};

use cs_client::front::screens::world::PlaceholderWorld;
use cs_engine::{
    assets::{Assets, ReleaseProfile, RuntimeProfile, supported_formats},
    front_scene::SelectVideo,
};
use cs_formats::cursor::CursorState;
use cs_platform::{
    config::{Player, Registry},
    window::PixelSize,
};
use cs_render::{
    GpuDevice,
    settings::{RenderSettings, config_keys},
};

use super::*;

const SIZE: PixelSize = PixelSize {
    width: 320,
    height: 240,
};
/// An object NPC template (MAP-553's shape: kind `npc`, a menu type, no look).
const LISTED: u32 = 100_077;
/// A template key the package's `npc_templates` does not hold: a null looks row (ENT-020).
const UNLISTED: u32 = 100_078;
const NPC: u32 = 20;
/// The synthetic zone's event object (`event_id = 1`, a banner shape at (20, 0.5, 18) turned a quarter turn).
const EVENT: u32 = 1;
const OBJECT: Vec3 = Vec3::new(20.0, 0.5, 18.0);

struct RenderedWorld {
    world: PlaceholderWorld,
    assets: Assets,
    front: FrontRuntime,
    clock: FrameLoop,
    log: Recording,
}

impl RenderedWorld {
    fn new(script: WorldScript) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        cs_testdata::front::settings::capture_content(root).unwrap();
        write_template(root);
        let resolver = Arc::new(
            cs_pack::load_folder(root, None, &cs_pack_core::Limits::default(), &supported_formats()).unwrap(),
        );
        let profile = RuntimeProfile::load(&resolver, &[]).unwrap();
        let content = FrontContent::load(profile.profile.clone(), &ReleaseProfile(&resolver)).unwrap();
        let registry = Registry::<Player>::new(config_keys()).unwrap();
        let config = registry
            .load_with_env(Default::default(), &Default::default(), &[])
            .unwrap();
        let settings = RenderSettings::from_config(&config).unwrap();
        let options = settings.render_options(profile.render);
        let mut assets = Assets::new(GpuDevice::headless().unwrap(), resolver, profile, &settings).unwrap();
        let characters = CHARACTERS
            .replace("nation = 1", "nation = 7")
            .replace("race = 1", "race = 31")
            .replace("class = 1", "class = 44")
            .replace("zone = 14", "zone = 1");
        let port = StubConfig::parse(fixture::stub(&characters, "").as_bytes())
            .unwrap()
            .into_port(3, "|")
            .unwrap()
            .with_world_script(script);
        let source = fixture::source(false, false).unwrap();
        let (front, clock, log) = movement_session_with_port(port, &source, "0.05", |front| *front = content);
        let world = PlaceholderWorld::load_zone(
            front.world_player().unwrap(),
            &mut assets,
            options,
            SIZE,
            Default::default(),
        )
        .unwrap()
        .unwrap();
        Self {
            world,
            assets,
            front,
            clock,
            log,
        }
    }

    /// One frame as the window runs it: the update (F6) and then the draw (F9), whose prepared objects the next
    /// frame's picks test.
    fn frame(&mut self) {
        self.assets.upload_pending().unwrap();
        self.clock.run(&mut self.front);
        self.world.tick(&mut self.front, &mut self.assets, SIZE).unwrap();
        drop(
            self.world
                .prepare(SIZE, &self.assets, SelectVideo::default(), &[], &[], (true, None))
                .unwrap(),
        );
    }

    fn input(&mut self, event: InputEvent) {
        self.front.queue_input(event);
        self.frame();
    }

    fn press(&mut self, button: MouseButton, position: CursorPosition) {
        for state in [ButtonState::Pressed, ButtonState::Released] {
            self.input(InputEvent::MouseButton {
                button,
                state,
                position,
                synthetic: false,
            });
        }
    }
}

fn write_template(root: &Path) {
    for (table, row) in [
        (
            "npc_templates",
            format!("id = {LISTED}\nkind = 'npc'\ntype = 24\n"),
        ),
        ("npc_combat", format!("id = {LISTED}\naggression = 'peaceful'\n")),
    ] {
        let path = root.join(format!("tables/{table}.toml"));
        let mut rows = std::fs::read_to_string(&path).unwrap_or_default();
        rows.push_str(&format!("\n[[row]]\n{row}"));
        std::fs::write(path, rows).unwrap();
    }
}

/// The pixel whose centre ray passes nearest `point` (the inverse of `cursor_ray`).
fn screen_point(camera: &Camera, point: Vec3) -> CursorPosition {
    let to = point - camera.eye();
    let depth = to.dot(camera.forward());
    assert!(depth > 0.0, "{point} is behind the camera");
    let tangent = (camera.fov_y_deg.to_radians() * 0.5).tan();
    let window = [SIZE.width as f32, SIZE.height as f32];
    let x = to.dot(camera.right()) / depth / (tangent * window[0] / window[1]);
    let y = -to.dot(camera.up()) / depth / tangent;
    CursorPosition {
        x: f64::from((x + 1.0) * 0.5 * window[0]),
        y: f64::from((y + 1.0) * 0.5 * window[1]),
    }
}

fn session(template_key: u32) -> RenderedWorld {
    // The player stands 3 m off the object along x and z, so the camera sees the banner's face at an angle.
    let mut spawn = entity_spawn(NPC, EntityKind::Npc, [OBJECT.x + 1.0, 0.0, OBJECT.z + 3.0]);
    if let ServerMessage::EntitySpawn {
        template,
        zone_object,
        equipment,
        appearance,
        nation,
        ..
    } = &mut spawn
    {
        *template = template_key;
        *zone_object = Some(EVENT);
        equipment.clear();
        appearance.clear();
        *nation = 0;
    }
    let player = [OBJECT.x + 3.0, 0.0, OBJECT.z - 3.0];
    let script = WorldScript::new(OWN)
        .at(
            60,
            ServerMessage::Teleport {
                position: player,
                heading: 0.0,
            },
        )
        .at(61, spawn);
    let mut session = RenderedWorld::new(script);
    for _ in 0..400 {
        session.frame();
        let placed = session
            .front
            .world_controls()
            .is_some_and(|controls| (controls.mover.position.x - player[0]).abs() < 0.01);
        if placed && store(&session.front).get(NPC).is_some() {
            break;
        }
    }
    assert!(store(&session.front).get(NPC).is_some(), "the object NPC spawned");
    for _ in 0..10 {
        session.frame();
    }
    session
}

/// Hovering the linked object leaves the cursor as it was (INP-041); a left press on the triangles it draws
/// selects the NPC and does not walk the player there (INP-051 step 2, INP-060); a right press within the object
/// range sends `Interact` for it, not `ObjectUse` (INP-065).
fn assert_picked_through_object(template_key: u32) {
    let mut session = session(template_key);
    let entity = store(&session.front).get(NPC).unwrap();
    assert_eq!(entity.traits.look, None);
    assert_eq!(entity.zone_object, Some(EVENT));
    assert!(entity.drawn_through_object());
    // The two-sided banner cloth hangs 1 to 1.8 m above the object's origin.
    let cursor = screen_point(session.world.camera(), OBJECT + Vec3::new(0.1, 1.4, 0.0));
    let before = session.front.world_cursor();
    assert_eq!(before, CursorState::Normal);
    session.input(InputEvent::CursorMoved(cursor));
    assert_eq!(
        session.front.world_cursor(),
        before,
        "hovering changes no cursor (INP-041)"
    );
    let start = session.front.world_controls().unwrap().mover.position;

    session.press(MouseButton::Left, cursor);
    assert_eq!(session.front.world_target(), Some(Selection::Entity(NPC)));
    for _ in 0..10 {
        session.frame();
    }
    let now = session.front.world_controls().unwrap().mover.position;
    assert!(
        now.distance(start) < 0.01,
        "the press walked the player from {start} to {now}"
    );

    session.press(MouseButton::Right, cursor);
    let messages = target_messages(&session.log);
    assert!(
        messages.contains(&ClientMessage::Target { target: Some(NPC) })
            && messages.contains(&ClientMessage::Interact { target: NPC })
            && !messages
                .iter()
                .any(|message| matches!(message, ClientMessage::ObjectUse { .. })),
        "{messages:?}"
    );
}

// ENT-120, ENT-020, INP-051 step 2, INP-060, INP-065, ZON-048 in the rendered scene: an object NPC whose template
// has no look is picked and used through the zone object its spawn links.
#[test]
fn ent_120_lookless_npc_is_picked_through_the_triangles_its_rendered_object_draws() {
    assert_picked_through_object(LISTED);
}

// ENT-020, ENT-120, INP-051 step 2, INP-058, HUD-051 in the rendered scene: a template key not in `npc_templates`
// is a null looks row, not one with `selectable = false`, so the linked NPC is still picked through its object.
#[test]
fn ent_120_unlisted_template_npc_is_picked_through_the_triangles_its_rendered_object_draws() {
    assert_picked_through_object(UNLISTED);
}
