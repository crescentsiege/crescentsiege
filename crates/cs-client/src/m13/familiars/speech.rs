use cs_formats::{
    layout::NodeKind,
    table::{RowRef, Value},
};
use cs_profile::Profile;
use cs_render::hud::world_text::View;
use cs_ui::{
    NodeId,
    text::TextMetrics,
    windows::{WindowId, WindowManager},
};
use cs_world::{
    entities::{Entity, Life},
    movement::Vec3,
};

use crate::{
    front::FrontRuntime,
    session::{
        m13::ClientMessage,
        messages::{EntityId, ServerMessage},
    },
};

use super::{
    model::Familiars,
    views::{name, number},
};

const WINDOW: &str = "familiar_balloon";

#[derive(Debug)]
pub(super) struct Balloon {
    window: WindowId,
    generation: u64,
    started: f64,
    expires: f64,
    extra_height: i32,
    text: Option<NodeId>,
    middle: Option<NodeId>,
    bottom: Option<NodeId>,
}

impl FrontRuntime {
    pub(crate) fn familiar_speaker(&self, row: RowRef<'_>) -> Option<EntityId> {
        if !matches!(name(row, "speaker"), Some("pet" | "pet_or_popup"))
            || self
                .current_setting("familiar.hide_balloons")
                .and_then(toml::Value::as_bool)
                == Some(true)
        {
            return None;
        }
        let model = &self.hud.as_ref()?.items.familiars;
        let level = u64::from(model.own()?.level);
        if let Some(Value::List(levels)) = row.get("pet_levels")
            && let [Value::UInt(min), Value::UInt(max)] = levels.as_slice()
            && (*min != 0 || *max != 0)
            && !(*min..=*max).contains(&level)
        {
            return None;
        }
        model.own
    }

    /// Returns true when the row was spoken or has no popup alternative.
    pub(crate) fn try_familiar_speech(&mut self, message: u32) -> bool {
        let Some(row) = self
            .content
            .tables
            .get("helper_messages")
            .and_then(|table| table.get(message))
        else {
            return false;
        };
        let pet_only = name(row, "speaker") == Some("pet");
        let Some(id) = self.familiar_speaker(row) else {
            return pet_only;
        };
        let action = number(row, "pet_action")
            .and_then(|action| u16::try_from(action).ok())
            .filter(|action| *action != 0);
        if !self.send_familiar(ClientMessage::FamiliarSpeak { message }) {
            return pet_only;
        }
        if let Some(world) = &mut self.world_entities
            && let Some(action) = action
        {
            world.store.mapped_action(id, action, None);
        }
        if let Some(hud) = &mut self.hud {
            let timeout = self.content.profile.float("fam.speech.timeout").unwrap_or(60.0);
            hud.items.familiars.speaking = Some((id, message, self.time.now + timeout));
        }
        true
    }

    pub(crate) fn familiar_speech_row(&self) -> Option<u32> {
        let (id, message, until) = self.hud.as_ref()?.items.familiars.speaking?;
        (self.time.now < until && self.world_entities().is_some_and(|world| world.get(id).is_some()))
            .then_some(message)
    }

    pub(crate) fn clear_own_familiar_speech(&mut self) {
        if let Some(hud) = &mut self.hud
            && let Some((id, _, _)) = hud.items.familiars.speaking.take()
            && let Some(balloon) = hud.items.familiars.balloons.remove(&id)
        {
            self.ui.windows.drop_window(balloon.window);
        }
    }

    pub(super) fn observe_familiar_speech(&mut self, message: &ServerMessage) {
        match message {
            ServerMessage::CompanionSpeech { id, message, owner } => {
                self.show_familiar_speech(*id, *message, owner)
            }
            ServerMessage::EntityDespawn { id, .. } | ServerMessage::CompanionGone { id, .. } => {
                if let Some(hud) = &mut self.hud {
                    let model = &mut hud.items.familiars;
                    if let Some(balloon) = model.balloons.remove(id) {
                        self.ui.windows.drop_window(balloon.window);
                    }
                    if model.speaking.is_some_and(|(speaker, _, _)| speaker == *id) {
                        model.speaking = None;
                    }
                }
            }
            ServerMessage::ZoneChange { .. } => {
                if let Some(hud) = &mut self.hud {
                    let model = &mut hud.items.familiars;
                    for balloon in std::mem::take(&mut model.balloons).into_values() {
                        self.ui.windows.drop_window(balloon.window);
                    }
                    model.speaking = None;
                }
            }
            _ => {}
        }
    }

    fn show_familiar_speech(&mut self, id: EntityId, message: u32, owner: &str) {
        let Some(generation) = self
            .world_entities()
            .and_then(|store| store.get(id))
            .filter(|entity| entity.companion.is_some())
            .map(|entity| entity.generation)
        else {
            return;
        };
        let Some(row) = self
            .content
            .tables
            .get("helper_messages")
            .and_then(|table| table.get(message))
        else {
            return;
        };
        let Some(text) = name(row, "text") else { return };
        let text = self.familiar_speech_text(text, owner).replace('|', "\n");
        let emoticon = name(row, "emoticon").map(str::to_owned);
        let Some(hud) = &mut self.hud else { return };
        let nation = u32::from(hud.items.player.nation);
        let model = &mut hud.items.familiars;
        let profile = &self.content.profile;
        let now = self.time.now;
        let expires = now + profile.float("fam.balloon.time").unwrap_or(7.0);
        if let Some((speaker, spoken, until)) = &mut model.speaking
            && *speaker == id
            && *spoken == message
        {
            *until = expires;
        }
        if let Some(previous) = model.balloons.remove(&id) {
            self.ui.windows.drop_window(previous.window);
        }
        let Some(window) = self.ui.windows.instantiate_copy(WINDOW, nation) else {
            return;
        };
        let Some(tree) = self.ui.windows.window_mut(window).map(|window| &mut window.tree) else {
            return;
        };
        if tree.root().is_none() {
            self.ui.windows.drop_window(window);
            return;
        };
        let bindings = cs_profile::engine::ui_bindings::companion::expand(
            &crate::hud::windows::BindingTree(tree),
            profile,
            WINDOW,
        )
        .controls();
        let control = |path| bindings.get(path).copied();
        let (label, emoticon_node, middle, bottom) = (
            control("txt_text"),
            control("img_emoticon"),
            control("img_middle"),
            control("img_bottom"),
        );
        let scale = tree.scale();
        let mut extra_height = 0;
        if let Some(node) = label.and_then(|id| tree.node_mut(id))
            && let NodeKind::Text(style) = &node.kind
        {
            let mut lines = text.split('\n');
            let first = lines.next().unwrap_or_default();
            let line = self
                .controls
                .text_metrics()
                .measure(&style.font, scale.factor() as f32, first);
            extra_height = (line.line_height.round() as i32 + scale.pixels(style.line_spacing))
                .saturating_mul(lines.count() as i32);
            node.text = Some(text);
        }
        if let Some(id) = emoticon_node {
            tree.set_hidden(id, emoticon.is_none());
            if let Some(node) = tree.node_mut(id)
                && let NodeKind::Image { texture, .. } = &mut node.kind
            {
                *texture = emoticon;
            }
        }
        model.balloons.insert(
            id,
            Balloon {
                window,
                generation,
                started: now,
                expires,
                extra_height,
                text: label,
                middle,
                bottom,
            },
        );
    }

    pub(crate) fn project_familiar_balloons(
        &mut self,
        view: View,
        mut pose: impl FnMut(&Entity) -> Option<(Vec3, Option<f32>)>,
    ) {
        let (Some(hud), Some(world)) = (&mut self.hud, &self.world_entities) else {
            return;
        };
        let now = self.time.now;
        let offset = self.content.profile.int("fam.balloon.offset").unwrap_or(65) as i32;
        let ui = &mut self.ui.windows;
        let offset = ui.scale().pixels(offset);
        hud.items.familiars.balloons.retain(|&id, balloon| {
            let Some(entity) = world.store.get(id).filter(|entity| {
                entity.generation == balloon.generation
                    && entity.life != Life::Removing
                    && now < balloon.expires
            }) else {
                ui.drop_window(balloon.window);
                return false;
            };
            let point = pose(entity)
                .filter(|_| !entity.hidden_enemy())
                .and_then(|(position, root)| {
                    let head = crate::hud::plates::head(entity, position, 0.0, root);
                    view.contains(head).then(|| view.project(head)).flatten()
                });
            if let Some([x, y]) = point
                && let Some(window) = ui.window(balloon.window)
            {
                let [l, t, r, b] = window.rect();
                let x = (x as i32).saturating_sub(r.saturating_sub(l) / 2);
                let y = (y as i32)
                    .saturating_sub(offset)
                    .saturating_sub(b.saturating_sub(t))
                    .saturating_sub(balloon.extra_height);
                ui.show_passive(balloon.window);
                ui.move_to(balloon.window, [x, y]);
                if let Some(window) = ui.window_mut(balloon.window) {
                    for (id, grow, translate) in [
                        (balloon.text, balloon.extra_height, 0),
                        (balloon.middle, balloon.extra_height, 0),
                        (balloon.bottom, 0, balloon.extra_height),
                    ] {
                        if let Some(id) = id
                            && let Some([l, t, r, b]) = window.tree.layout_rect(id)
                            && let Some(node) = window.tree.node_mut(id)
                        {
                            node.rect = [
                                x.saturating_add(l),
                                y.saturating_add(t).saturating_add(translate),
                                x.saturating_add(r),
                                y.saturating_add(b).saturating_add(translate).saturating_add(grow),
                            ];
                        }
                    }
                }
            } else {
                ui.hide_immediately(balloon.window);
            }
            true
        });
    }
}

impl Familiars {
    pub(crate) fn balloon_alpha(
        &self,
        ui: &WindowManager,
        root: NodeId,
        profile: &Profile,
        now: f64,
    ) -> Option<f32> {
        let balloon = self.balloons.values().find(|balloon| {
            ui.window(balloon.window)
                .is_some_and(|window| window.tree.root() == Some(root))
        })?;
        let fade = profile.float("fam.balloon.fade").unwrap_or(1.0);
        Some(if fade == 0.0 {
            1.0
        } else {
            ((now - balloon.started).min(balloon.expires - now) / fade).clamp(0.0, 1.0) as f32
        })
    }
}
