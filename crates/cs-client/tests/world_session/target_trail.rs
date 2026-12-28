//! The target bar's trail (HUD-056, UIS-036, Q-2514): on a bar with a trail image a new hp sets the fill at once and
//! the trail follows with no delay at `hud.target.trail_rate` (40 per second by default); the first reply after a
//! selection sets both; a bar without a trail keeps `hud.target.rate`'s smoothing.

use cs_formats::layout::{LayoutNode, NodeKind};
use cs_profile::{MemorySource, ProfileSource};

use super::*;

const FIRST: u32 = 12;
const SECOND: u32 = 13;
/// The trail's step in one 0.05 s frame at the default 40 per second.
const TRAIL_STEP: f64 = 2.0;

/// The fixture HUD polling only at selection; with `trail`, `pro_target` holds a trail image (role 2).
fn source(trail: bool) -> MemorySource {
    let mut source = cs_testdata::hud::source("target.hp_poll = 0.0\n", false).unwrap();
    if trail {
        let path = "ui/hud/target_bar.cslayout";
        let mut layout =
            cs_formats::layout::read(&source.read(path, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
        let bar = layout
            .root
            .children
            .iter_mut()
            .find(|node| node.id == "pro_target")
            .unwrap();
        let [l, t, r, b] = bar.rect;
        let image = LayoutNode {
            kind: NodeKind::Image {
                texture: None,
                uv: [0.0, 0.0, 1.0, 1.0],
                animated: false,
                fps: 0.0,
            },
            id: "trail".into(),
            rect: [0, 0, r - l, b - t],
            role: 2,
            children: Vec::new(),
            ..bar.clone()
        };
        bar.children.push(image);
        source.insert(path, cs_formats::layout::write(&layout).unwrap());
    }
    source
}

/// Two monsters; the first answers 100 of 100, the second 50 of 100; emotes 1 to 3 bring the first's hits and healing.
fn script() -> WorldScript {
    let hp = |id, hp, change| ServerMessage::TargetHp {
        id,
        hp,
        hp_max: 100,
        change,
    };
    WorldScript::new(OWN)
        .at(0, target_spawn(FIRST, EntityKind::Monster, 0.0, 2.0, 2, 0))
        .at(0, target_spawn(SECOND, EntityKind::Monster, 0.0, 2.0, 2, 0))
        .on_send(
            ClientMessage::TargetHpRequest { target: FIRST },
            [(0, hp(FIRST, 100, 0))],
        )
        .on_send(
            ClientMessage::TargetHpRequest { target: SECOND },
            [(0, hp(SECOND, 50, 0))],
        )
        .on_send(ClientMessage::Emote { action: 1 }, [(0, hp(FIRST, 60, -40))])
        .on_send(ClientMessage::Emote { action: 2 }, [(0, hp(FIRST, 40, -20))])
        .on_send(ClientMessage::Emote { action: 3 }, [(0, hp(FIRST, 90, 50))])
}

struct Session {
    front: FrontRuntime,
    clock: FrameLoop,
    picks: PickFixture,
}

impl Session {
    fn start(trail: bool) -> Self {
        let (mut front, clock, _) = movement_session_from(script(), &source(trail), npc_templates);
        front.resize_ui([800, 600], cs_ui::placement::UiScale::default());
        Self {
            front,
            clock,
            picks: PickFixture::default(),
        }
    }

    fn select(&mut self, id: u32) {
        self.picks.bodies.clear();
        self.picks.body(id, true, true);
        click_target(
            &mut self.front,
            &mut self.clock,
            &mut self.picks,
            MouseButton::Left,
            700.0 + f64::from(id),
        );
        assert_eq!(self.front.world_target(), Some(Selection::Entity(id)));
    }

    /// The bar's value and trail.
    fn bar(&self) -> (f64, f64) {
        match &target_control(&self.front, "pro_target").control {
            cs_ui::controls::ControlState::Progress(progress) => (progress.value(), progress.trail()),
            _ => unreachable!(),
        }
    }

    /// The bar after each of `frames` frames.
    fn frames(&mut self, frames: usize) -> Vec<(f64, f64)> {
        (0..frames)
            .map(|_| {
                target_step(&mut self.front, &mut self.clock, &mut self.picks);
                self.bar()
            })
            .collect()
    }

    /// Sends emote `action`, whose reply moves the selection's hp, and returns the bar after each of `frames` frames
    /// and the first of them the value changed in (the reply lands, and a smooth bar moves, within three frames).
    fn hit(&mut self, action: u16, frames: usize) -> (Vec<(f64, f64)>, usize) {
        let before = self.bar().0;
        self.front.send_world(ClientMessage::Emote { action }).unwrap();
        let shown = self.frames(frames);
        let first = shown.iter().position(|(value, _)| *value != before);
        assert!(first.is_some_and(|first| first < 3), "{shown:?}");
        let first = first.unwrap();
        (shown, first)
    }

    /// As [`Session::hit`], from the frame the value changed in.
    fn changed(&mut self, action: u16, frames: usize) -> Vec<(f64, f64)> {
        let (mut shown, first) = self.hit(action, frames + 3);
        shown.drain(..first);
        shown.truncate(frames);
        shown
    }
}

fn near(a: f64, b: f64) -> bool {
    // Frames are 0.05 s give or take a rounding, which adds up over a run.
    (a - b).abs() < 1e-3
}

/// The frames the trail has moved in on the first frame of `shown`: 0 or 1, as the bar ticks before or after the
/// reply in that frame.
fn ticked(shown: &[(f64, f64)], from: f64) -> usize {
    let moved = (from - shown.first().unwrap().1).abs() / TRAIL_STEP;
    assert!(near(moved, 0.0) || near(moved, 1.0), "{shown:?}");
    moved.round() as usize
}

/// HUD-056 (Q-2514): on a trail bar, 100 to 60 sets the fill to 60 at once, and the trail follows at 40 per second:
/// 80 after 0.5 s, 60 after 1 s, and no further.
#[test]
fn hud_056_q2514_target_trail_follows_a_hit_at_the_trail_rate() {
    let mut session = Session::start(true);
    session.select(FIRST);
    session.frames(2);
    assert_eq!(session.bar(), (100.0, 100.0), "the first reply sets both");
    let shown = session.changed(1, 25);
    assert!(shown.iter().all(|(value, _)| *value == 60.0), "{shown:?}");
    let offset = ticked(&shown, 100.0);
    // Frames are 0.05 s: 0.5 s after the reply is ten ticks of the bar, 1 s twenty.
    assert!(near(shown[10 - offset].1, 80.0), "{shown:?}");
    assert!(shown[19 - offset].1 > 60.0 + 1.0, "{shown:?}");
    assert!(near(shown[20 - offset].1, 60.0), "{shown:?}");
    assert!(
        shown[20 - offset..].iter().all(|&(_, trail)| near(trail, 60.0)),
        "{shown:?}"
    );
    assert_eq!(shown.last().unwrap().1, 60.0);
}

/// HUD-056 (Q-2514): a second hit while the trail moves sets the fill at once and moves where the trail goes, not its
/// place or speed; healing sets the fill up at once and the trail rises after it at the same rate.
#[test]
fn hud_056_q2514_target_trail_takes_a_second_hit_and_healing_at_the_same_speed() {
    let mut session = Session::start(true);
    session.select(FIRST);
    session.frames(2);
    let (first, from) = session.hit(1, 6);
    let first = &first[from..];
    let (second, landed) = session.hit(2, 40);
    assert!(first.iter().all(|(value, _)| *value == 60.0), "{first:?}");
    assert!(
        second[..landed].iter().all(|(value, _)| *value == 60.0),
        "{second:?}"
    );
    assert!(
        second[landed..].iter().all(|(value, _)| *value == 40.0),
        "{second:?}"
    );
    let trail: Vec<f64> = first.iter().chain(&second).map(|&(_, trail)| trail).collect();
    let offset = ticked(first, 100.0);
    // One step a frame from 100 down to 40, through the second hit, then still.
    for (frame, &value) in trail.iter().enumerate() {
        let expected = (100.0 - TRAIL_STEP * (frame + offset) as f64).max(40.0);
        assert!(near(value, expected), "frame {frame}: {trail:?}");
    }
    assert_eq!(*trail.last().unwrap(), 40.0);

    let healed = session.changed(3, 30);
    assert!(healed.iter().all(|(value, _)| *value == 90.0), "{healed:?}");
    let offset = ticked(&healed, 40.0);
    for (frame, &(_, value)) in healed.iter().enumerate() {
        let expected = (40.0 + TRAIL_STEP * (frame + offset) as f64).min(90.0);
        assert!(near(value, expected), "frame {frame}: {healed:?}");
    }
    assert_eq!(healed.last().unwrap().1, 90.0);
}

/// HUD-056 (Q-2514): a new selection while the trail lags sets the value and the trail together, and so does its
/// first reply.
#[test]
fn hud_056_q2514_target_trail_a_new_selection_sets_both() {
    let mut session = Session::start(true);
    session.select(FIRST);
    session.frames(2);
    let lagging = session.changed(1, 3);
    assert!(lagging.last().unwrap().1 > 90.0, "{lagging:?}");
    session.select(SECOND);
    let shown = session.frames(5);
    assert!(shown.iter().all(|(value, trail)| value == trail), "{shown:?}");
    assert_eq!(*shown.last().unwrap(), (50.0, 50.0));
}

/// HUD-056 (Q-2514): a bar without a trail image keeps `hud.target.rate`'s smoothing (50 per second, no delay), its
/// trail value moving with it.
#[test]
fn hud_056_q2514_target_bar_without_a_trail_smooths_as_before() {
    let mut session = Session::start(false);
    session.select(FIRST);
    session.frames(2);
    assert_eq!(session.bar(), (100.0, 100.0));
    let shown = session.changed(1, 20);
    assert!(shown.iter().all(|(value, trail)| value == trail), "{shown:?}");
    assert!(shown[0].0 > 60.0, "{shown:?}");
    let offset = ((100.0 - shown[0].0) / 2.5).round() as usize;
    for (frame, &(value, _)) in shown.iter().enumerate() {
        let expected = (100.0 - 2.5 * (frame + offset) as f64).max(60.0);
        assert!(near(value, expected), "frame {frame}: {shown:?}");
    }
    assert_eq!(shown.last().unwrap().0, 60.0);
}
