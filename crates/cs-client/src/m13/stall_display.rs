//! MCH-030 to MCH-032 world presentation.

use std::collections::{BTreeMap, BTreeSet};

use cs_engine::{
    assets::{Assets, Result},
    scene::{Object, Placement, Preview},
};
use cs_formats::layout::Rect;
use cs_profile::{
    Profile, ProfileValue,
    engine::hud::{Relation, TextEffect, TextStyle},
};
use cs_render::hud::world_text::View;
use cs_world::{
    entities::{Entity, EntityId, Life},
    movement::Vec3,
};

use crate::{front::FrontRuntime, hud::rules, session::messages::EntityKind};

use super::{
    field,
    merchant_ui::{field_float, field_int},
    stalls::Board,
    string,
};

#[derive(Debug, Clone)]
pub(super) struct Counter {
    pub asset: String,
    origin: Vec3,
    heading: f32,
    offset: f32,
    // The sign's pose stays fixed while the merchant's model dimensions load.
    placement: Option<Placement>,
}

impl Counter {
    fn place(&mut self, radius: f32) -> Placement {
        *self
            .placement
            .get_or_insert_with(|| counter_placement(self.origin, self.heading, radius, self.offset))
    }
}

impl FrontRuntime {
    pub(crate) fn place_stall_counters(&mut self, entity: EntityId) {
        let (Some(world), Some(hud)) = (&self.world_entities, &mut self.hud) else {
            return;
        };
        let Some(owner) = world.store.get(entity) else {
            return;
        };
        let stalls = &mut hud.items.merchants.stalls;
        let Some(sign) = stalls.signs.get(&entity).filter(|sign| sign.counter.is_none()) else {
            return;
        };
        let Some(style) = stalls.style(sign.style) else {
            return;
        };
        let Some(asset) = style.model.clone() else { return };
        let pose = owner.motion.displayed;
        let counter = Counter {
            asset,
            origin: pose.position,
            heading: pose.heading,
            offset: style.offset,
            placement: None,
        };
        if let Some(sign) = stalls.signs.get_mut(&entity) {
            sign.counter = Some(counter);
        }
    }

    pub(crate) fn project_stall_board(
        &mut self,
        view: View,
        mut pose: impl FnMut(&Entity) -> Option<(Vec3, Option<f32>)>,
    ) {
        let next = (|| {
            let world = self.world_entities.as_ref()?;
            let hud = self.hud.as_ref()?;
            let own = world.store.own_entity()?;
            let stalls = &hud.items.merchants.stalls;
            let mut candidate = |entity: &Entity| {
                if entity.life == Life::Removing || entity.hidden_enemy() {
                    return None;
                }
                let (position, sitting_root) =
                    pose(entity).unwrap_or((entity.motion.displayed.position, None));
                let head = crate::hud::plates::head(entity, position, 0.0, sitting_root);
                let raised = stalls
                    .view_height
                    .map_or(head, |height| position + Vec3::Y * height);
                let radius = stalls.view_radius * entity.traits.radius + stalls.view_margin;
                board_in_view(view, position, raised, radius).then_some((entity.id, head))
            };
            let chosen = if stalls.merchant(own.id) {
                candidate(own)
            } else {
                None
            }
            .or_else(|| {
                if world.hide_other_characters {
                    return None;
                }
                stalls
                    .signs
                    .keys()
                    .filter_map(|&id| {
                        let entity = world.store.get(id).filter(|entity| entity.id != own.id)?;
                        let distance = entity
                            .motion
                            .displayed
                            .position
                            .distance_squared(own.motion.displayed.position);
                        if distance > stalls.board_range * stalls.board_range {
                            return None;
                        }
                        let relation = if own.nation == entity.nation {
                            Relation::PlayerAlly
                        } else {
                            Relation::PlayerEnemy
                        };
                        if !rules::matches(
                            &stalls.board_when,
                            relation,
                            EntityKind::Player,
                            own.nation,
                            &|name| {
                                hud.social_plate_mark(entity, own, name)
                                    || name == "party" && world.targeting.party.contains(&id)
                                    || name == "hostile"
                                        && world.hostility(&self.content).hostile(
                                            &world.store,
                                            entity,
                                            &world.targeting.party,
                                        )
                                    || name == "event" && self.merchant_event_player() == Some(id)
                            },
                        ) {
                            return None;
                        }
                        Some((distance, candidate(entity)?))
                    })
                    .min_by(|(a, _), (b, _)| a.total_cmp(b))
                    .map(|(_, candidate)| candidate)
            })?;
            let (merchant, head) = chosen;
            let merchant = world.store.get(merchant)?;
            let sign = stalls.signs.get(&merchant.id)?;
            let style = stalls.style(sign.style)?;
            let point = view.project(head + Vec3::Y * (merchant.traits.height * stalls.board_raise))?;
            let window = hud.windows.m13.id(&self.ui.windows, &style.board)?;
            let rect = self.ui.windows.window(window)?.rect();
            let [_, _, _, gap] = self.ui.windows.scale().rect([0, 0, 0, style.board_gap]);
            let position = board_position(point, rect, gap);
            let board = Board {
                owner: merchant.id,
                window: style.board.clone(),
                items: sign.items.iter().copied().take(style.board_cells).collect(),
                own: merchant.id == own.id,
            };
            Some((window, position, board))
        })();

        let Some(hud) = &mut self.hud else { return };
        let stalls = &mut hud.items.merchants.stalls;
        if let Some(previous) = &stalls.board
            && let Some(window) = hud.windows.m13.id(&self.ui.windows, &previous.window)
            && next.as_ref().is_none_or(|(chosen, _, _)| *chosen != window)
        {
            self.ui.windows.hide_immediately(window);
        }
        stalls.board = next.map(|(window, position, board)| {
            self.ui.windows.show_passive(window);
            self.ui.windows.move_to(window, position);
            board
        });
        self.merchant_ui(|merchants, ui| merchants.refresh_grids(ui));
    }

    pub(crate) fn stack_stall_board(&mut self) {
        let Some(hud) = &self.hud else { return };
        let Some(board) = &hud.items.merchants.stalls.board else {
            return;
        };
        let windows = &mut self.ui.windows;
        let Some(board) = hud.windows.m13.id(windows, &board.window) else {
            return;
        };
        let back = windows
            .visible()
            .rev()
            .find(|(id, _)| *id != board)
            .map(|(id, _)| id);
        if let Some(back) = back {
            windows.stack_below(board, back);
        }
    }

    pub(crate) fn update_stall_models(
        &mut self,
        models: &mut StallModels,
        assets: &mut Assets,
        model_view: impl FnMut(&Entity) -> Option<(f32, bool)>,
    ) {
        let (Some(hud), Some(world)) = (&mut self.hud, &self.world_entities) else {
            return;
        };
        models.update(
            assets,
            &mut hud.items.merchants.stalls.signs,
            &world.store,
            model_view,
        );
    }
}

fn board_in_view(view: View, position: Vec3, raised: Vec3, radius: f32) -> bool {
    view.sphere_visible(position, radius) || view.sphere_visible(raised, radius)
}

fn counter_placement(position: Vec3, heading: f32, radius: f32, offset: f32) -> Placement {
    let (sin, cos) = heading.sin_cos();
    Placement {
        position: position + Vec3::new(sin, 0.0, cos) * (offset * radius),
        heading,
        ..Placement::default()
    }
}

fn board_position([x, y]: [f32; 2], [left, top, right, bottom]: Rect, gap: i32) -> [i32; 2] {
    [
        (x as i32).saturating_sub(right.saturating_sub(left) / 2),
        (y as i32)
            .saturating_sub(bottom.saturating_sub(top))
            .saturating_sub(gap),
    ]
}

pub(crate) fn merchant_plate_style(profile: &Profile, ordinary: &TextStyle) -> Option<TextStyle> {
    let row = profile.get("mch.stall.plate")?;
    if field(row, "show") != Some(&ProfileValue::Bool(true)) {
        return None;
    }
    let Some(style) = field(row, "style") else {
        return Some(ordinary.clone());
    };
    Some(TextStyle {
        role: field(style, "role")
            .and_then(string)
            .unwrap_or(&ordinary.role)
            .to_owned(),
        size: field_float(style, "size").map_or(ordinary.size, |value| value as f32),
        bold: field(style, "bold").map_or(ordinary.bold, |value| value == &ProfileValue::Bool(true)),
        colour: field_int(style, "colour").map_or(ordinary.colour, |value| value as u32),
        effect: match field(style, "effect").and_then(string) {
            Some("none") => TextEffect::None,
            Some("shadow") => TextEffect::Shadow,
            Some("drop") => TextEffect::Drop,
            Some("outline") => TextEffect::Outline,
            _ => ordinary.effect,
        },
    })
}

#[derive(Debug, Default)]
pub(crate) struct StallModels {
    loaded: BTreeMap<EntityId, (String, Object)>,
    missing: BTreeSet<String>,
    visible: Vec<EntityId>,
}

impl StallModels {
    fn update(
        &mut self,
        assets: &mut Assets,
        signs: &mut BTreeMap<EntityId, super::stalls::Sign>,
        store: &cs_world::entities::EntityStore,
        mut model_view: impl FnMut(&Entity) -> Option<(f32, bool)>,
    ) {
        self.loaded.retain(|id, (asset, _)| {
            signs
                .get(id)
                .and_then(|sign| sign.counter.as_ref())
                .is_some_and(|counter| counter.asset == *asset)
        });
        self.visible.clear();
        for (&id, sign) in signs {
            let Some(counter) = &mut sign.counter else {
                continue;
            };
            let Some((radius, visible)) = store
                .get(id)
                .filter(|entity| entity.life != Life::Removing && !entity.hidden_enemy())
                .and_then(&mut model_view)
            else {
                continue;
            };
            let placement = counter.place(radius);
            if !visible || self.missing.contains(&counter.asset) {
                continue;
            }
            match self.loaded.entry(id) {
                std::collections::btree_map::Entry::Occupied(mut entry) => {
                    entry.get_mut().1.placement = placement;
                }
                std::collections::btree_map::Entry::Vacant(entry) => {
                    match load_model(assets, &counter.asset, placement) {
                        Ok(object) => {
                            entry.insert((counter.asset.clone(), object));
                        }
                        Err(error) => {
                            tracing::warn!(asset = %counter.asset, %error, "stall counter could not load");
                            self.missing.insert(counter.asset.clone());
                            continue;
                        }
                    }
                }
            }
            self.visible.push(id);
        }
    }

    /// ANI-050 (Q-1642): each visible counter's character simulates its cloak in the entity update (F6.3), standing,
    /// at its update LOD from this frame's `view`; the draw (F9) only draws it.
    pub(crate) fn update_cloaks(
        &mut self,
        assets: &Assets,
        view: &cs_engine::scene::View,
        elapsed: std::time::Duration,
    ) -> Result<()> {
        for id in &self.visible {
            if let Some((_, object)) = self.loaded.get_mut(id)
                && let Preview::Character(character) = &mut object.preview
            {
                let stand = cs_world::character_runtime::cloak::Movement::Stand;
                character.update_cloak(assets, view, object.placement, stand, elapsed)?;
            }
        }
        Ok(())
    }

    /// The clocks of the effects each visible counter's attached effect plugs show (T-ENG-01).
    #[cfg(all(test, feature = "dev"))]
    #[cfg(feature = "gpu")]
    pub(crate) fn effect_plug_clocks(&self) -> Vec<Vec<f32>> {
        self.visible
            .iter()
            .filter_map(|id| match &self.loaded.get(id)?.1.preview {
                Preview::Character(character) => Some(character.effect_plug_clocks()),
                Preview::Geometry(_) => None,
            })
            .collect()
    }

    pub(crate) fn with_objects<T>(
        &mut self,
        objects: &mut Vec<Object>,
        draw: impl FnOnce(&mut [Object]) -> T,
    ) -> T {
        let own_objects = objects.len();
        let mut added = Vec::new();
        for &id in &self.visible {
            if let Some((asset, object)) = self.loaded.remove(&id) {
                added.push((id, asset));
                objects.push(object);
            }
        }
        let result = draw(objects);
        for ((id, asset), object) in added.into_iter().zip(objects.drain(own_objects..)) {
            self.loaded.insert(id, (asset, object));
        }
        result
    }
}

fn load_model(assets: &mut Assets, asset: &str, placement: Placement) -> Result<Object> {
    let id = asset.parse()?;
    let kind = assets
        .resolver
        .get(&id)
        .ok_or("stall counter asset is unavailable")?
        .entry()
        .kind;
    Ok(Object {
        preview: Preview::load(assets, &id, kind)?,
        placement,
        pose: None,
        time: None,
        shape_time: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_mch_030_counter_offsets_use_the_loaded_model_radius_once() {
        let position = Vec3::new(3.0, 4.0, 5.0);
        let mut counter = Counter {
            asset: "fixture/counter.glb".into(),
            origin: position,
            heading: 0.0,
            offset: 0.8,
            placement: None,
        };
        let straight = counter.place(2.0);
        assert_eq!(straight.position, Vec3::new(3.0, 4.0, 6.6));
        assert_eq!(counter.place(4.0).position, straight.position);
        let heading = std::f32::consts::FRAC_PI_2;
        let right = counter_placement(position, heading, 2.0, 1.5);
        assert!(right.position.distance(Vec3::new(6.0, 4.0, 5.0)) < 0.00001);
        assert_eq!(right.heading, heading);
    }

    #[test]
    fn t_mch_031_either_stall_sphere_can_meet_the_view() {
        let camera = cs_render::shading::Camera::perspective(
            Vec3::ZERO,
            Vec3::NEG_Z,
            Vec3::Y,
            std::f32::consts::FRAC_PI_2,
            1.0,
            0.1,
            10.0,
        )
        .unwrap();
        let view = View::new(camera, cs_platform::window::PixelSize::new(100, 100));
        let feet = Vec3::new(0.0, -2.0, -1.0);
        let head = feet + Vec3::Y * 2.0;
        assert!(board_in_view(view, feet, head, 0.0));
        assert!(board_in_view(view, head, head + Vec3::Y * 2.0, 0.0));
        let raised = feet + Vec3::Y * 0.75;
        assert!(!board_in_view(view, feet, raised, 0.0));
        assert!(board_in_view(view, feet, raised, 0.2));
    }

    // MCH-081 (TST-020): release microbenchmark of the per-frame board choice over 1,000 merchants,
    // all within `mch.stall.board_range` of the player. It times the whole projection step, which
    // also refreshes the merchant windows' cells, so it bounds the choice from above.
    #[test]
    #[ignore = "release microbenchmark, run with --release --ignored"]
    fn mch_081_board_choice_over_1000_merchants() {
        use cs_proto as wire;
        use std::{hint::black_box, time::Instant};

        let mut fixture = crate::front::social_test::Fixture::new("", &[], |_| {});
        let merchants = 1_000_u32;
        for n in 0..merchants {
            let id = 100 + n;
            let angle = n as f32 * 2.399_963;
            let reach = 1.0 + 8.0 * n as f32 / merchants as f32;
            let position = [reach * angle.sin(), 0.0, reach * angle.cos()];
            fixture.spawn(id, &format!("Seller{n}"), 1 + (n % 2) as u8, position, None);
            fixture.reply(wire::ServerMessage::StallSign(wire::StallSign {
                owner: id,
                open: true,
                style: 0,
                title: "Wares".into(),
                board: vec![7, 0],
            }));
        }
        let stalls = &fixture.front.hud.as_ref().unwrap().items.merchants.stalls;
        assert_eq!(stalls.signs.len(), merchants as usize);
        let camera = cs_render::shading::Camera::perspective(
            Vec3::new(0.0, 5.0, -14.0),
            Vec3::new(0.0, 0.0, 6.0),
            Vec3::Y,
            0.9,
            4.0 / 3.0,
            0.1,
            100.0,
        )
        .unwrap();
        let view = View::new(camera, cs_platform::window::PixelSize::new(1024, 768));
        let pose = |entity: &Entity| Some((entity.motion.displayed.position, None));
        for _ in 0..20 {
            fixture.front.project_stall_board(black_box(view), pose);
        }
        let frames = 200_u32;
        let start = Instant::now();
        for _ in 0..frames {
            fixture.front.project_stall_board(black_box(view), pose);
        }
        let per_frame = start.elapsed() / frames;
        println!("MCH-081 board choice over {merchants} merchants: {per_frame:?} per frame");
        assert!(
            per_frame.as_secs_f64() <= 0.000_1,
            "{per_frame:?} exceeds the 0.1 ms budget"
        );
    }
}
