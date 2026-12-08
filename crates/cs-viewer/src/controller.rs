//! Viewer input from the world and preview panels.

use cs_engine::{
    assets::Result,
    scene::{
        DebugViews, WorldControlEdits, WorldScene,
        character::{Character, CharacterAction, LoopMode},
    },
};
use cs_pack_core::AssetId;

pub fn draw_preview_controls(
    ui: &mut egui::Ui,
    debug: &mut DebugViews,
    character: Option<&mut Character>,
    part_ids: &[AssetId],
) -> Option<CharacterAction> {
    use CharacterAction as Action;

    let mut action = None;
    egui::Panel::right("preview_controls")
        .resizable(true)
        .default_size(240.0)
        .show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.heading("View");
                ui.checkbox(&mut debug.grid, "Grid");
                ui.checkbox(&mut debug.wireframe, "Wireframe");
                ui.checkbox(&mut debug.bounds, "Bounds");
                ui.checkbox(&mut debug.collision, "Collision meshes");
                ui.checkbox(&mut debug.normals, "Normals");
                let Some(character) = character else { return };
                ui.checkbox(&mut character.cloaks, "Cloaks");
                ui.checkbox(&mut character.trails, "Weapon trails");
                ui.separator();

                ui.heading("Animation");
                let main = character.main();
                let clips = character.clips();
                egui::ComboBox::from_id_salt("main_clip")
                    .selected_text(clips.get(main).map_or("Select clip", |clip| clip.name.as_str()))
                    .show_ui(ui, |ui| {
                        for (i, clip) in clips.clips().iter().enumerate() {
                            if ui.selectable_label(i == main, &clip.name).clicked() {
                                action = Some(Action::Clip(i));
                            }
                        }
                    });
                let playing = character.playing();
                if ui.button(if playing { "Pause" } else { "Play" }).clicked() {
                    action = Some(Action::PlayPause);
                }
                let mut speed = character.speed();
                if ui
                    .add(
                        egui::Slider::new(&mut speed, 0.01..=10.0)
                            .logarithmic(true)
                            .text("Speed"),
                    )
                    .changed()
                {
                    action = Some(Action::Speed(speed));
                }
                if let Some(clip) = clips.get(main) {
                    let mut frame = character.frame();
                    if ui
                        .add(
                            egui::Slider::new(&mut frame, clip.start..=clip.end.max(clip.start))
                                .text("Frame")
                                .fixed_decimals(2),
                        )
                        .changed()
                    {
                        action = Some(Action::Scrub(frame));
                    }
                    let mode = character.loop_mode();
                    egui::ComboBox::from_id_salt("loop_mode")
                        .selected_text(match mode {
                            LoopMode::Authored => clip.loop_mode.name(),
                            LoopMode::Once => "Once and hold",
                        })
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(
                                    mode == LoopMode::Authored,
                                    format!("Authored ({})", clip.loop_mode.name()),
                                )
                                .clicked()
                            {
                                action = Some(Action::Loop(LoopMode::Authored));
                            }
                            if ui
                                .selectable_label(mode == LoopMode::Once, "Once and hold")
                                .clicked()
                            {
                                action = Some(Action::Loop(LoopMode::Once));
                            }
                        });
                }
                if character.has_upper() {
                    ui.label("Upper body");
                    let upper = character.upper();
                    egui::ComboBox::from_id_salt("upper_clip")
                        .selected_text(
                            upper
                                .and_then(|i| clips.get(i))
                                .map_or("None", |clip| clip.name.as_str()),
                        )
                        .show_ui(ui, |ui| {
                            if ui.selectable_label(upper.is_none(), "None").clicked() && upper.is_some() {
                                action = Some(Action::StopUpper);
                            }
                            for (i, clip) in clips.clips().iter().enumerate() {
                                if ui.selectable_label(upper == Some(i), &clip.name).clicked() {
                                    action = Some(Action::Upper(i));
                                }
                            }
                        });
                }
                ui.separator();
                ui.heading("Appearance");
                let current_lod = character.lod_override();
                egui::ComboBox::from_label("LOD")
                    .selected_text(lod_label(current_lod))
                    .show_ui(ui, |ui| {
                        for lod in std::iter::once(None).chain((0..4).map(Some)) {
                            if ui.selectable_label(current_lod == lod, lod_label(lod)).clicked() {
                                action = Some(Action::Lod(lod));
                            }
                        }
                    });
                for (slot, selected) in character.part_slots() {
                    ui.label(slot);
                    egui::ComboBox::from_id_salt(("part", slot))
                        .selected_text(selected.map_or("None", AssetId::as_str))
                        .show_ui(ui, |ui| {
                            if ui.selectable_label(selected.is_none(), "None").clicked() {
                                action = Some(Action::Part {
                                    slot: slot.to_owned(),
                                    id: None,
                                });
                            }
                            for id in part_ids {
                                if ui.selectable_label(selected == Some(id), id.as_str()).clicked() {
                                    action = Some(Action::Part {
                                        slot: slot.to_owned(),
                                        id: Some(id.clone()),
                                    });
                                }
                            }
                        });
                }
                for (slot, plug) in character.plug_slots() {
                    if let Some((id, mut enabled)) = plug {
                        if ui.checkbox(&mut enabled, slot).on_hover_text(id).changed() {
                            action = Some(Action::Plug {
                                slot: slot.to_owned(),
                                enabled,
                            });
                        }
                    } else {
                        ui.add_enabled(false, egui::Checkbox::new(&mut false, slot));
                    }
                }
            });
        });
    action
}

fn lod_label(lod: Option<usize>) -> String {
    lod.map_or_else(|| "Auto".into(), |index| format!("LOD {index}"))
}

pub fn draw_world_controls(ui: &mut egui::Ui, world: &mut WorldScene) -> Result<()> {
    world.edit_controls(|controls, state| {
        let locked = state.clock_locked;
        let mut hour = state.hour;
        let range = controls.range;
        let mut weather = state.weather;
        let mut weather_changed = false;
        let mut time_changed = false;
        let mut scale_changed = false;
        egui::Panel::right("world_controls")
            .resizable(true)
            .default_size(260.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.heading("World");
                    time_changed = ui
                        .add_enabled(
                            !locked,
                            egui::Slider::new(&mut hour, 0.0..=23.9999)
                                .text("Time of day")
                                .suffix(" h")
                                .clamping(egui::SliderClamping::Edits),
                        )
                        .changed();
                    scale_changed = ui
                        .add_enabled(
                            !locked,
                            egui::Slider::new(&mut controls.clock_scale, 0.01..=3600.0)
                                .logarithmic(true)
                                .text("Clock scale")
                                .suffix("x")
                                .clamping(egui::SliderClamping::Edits),
                        )
                        .changed();
                    let selected = state.presets.iter().find(|preset| preset.id == weather.preset);
                    ui.add_enabled_ui(!state.weather_locked, |ui| {
                        egui::ComboBox::from_label("Weather")
                            .selected_text(selected.map_or_else(|| weather.preset.to_string(), preset_name))
                            .show_ui(ui, |ui| {
                                for preset in state.presets {
                                    if ui
                                        .selectable_value(&mut weather.preset, preset.id, preset_name(preset))
                                        .changed()
                                    {
                                        weather_changed = true;
                                    }
                                }
                            });
                    });
                    let [min, max] = state
                        .presets
                        .iter()
                        .find(|preset| preset.id == weather.preset)
                        .map_or([0.0, 100.0], |preset| preset.intensity);
                    weather_changed |= ui
                        .add(
                            egui::Slider::new(&mut weather.intensity, min..=max)
                                .text("Intensity")
                                .suffix("%"),
                        )
                        .changed();
                    ui.add(
                        egui::Slider::new(&mut controls.distance, range.min.min(range.max)..=range.max)
                            .text("View distance")
                            .suffix(" m"),
                    );
                    ui.checkbox(&mut controls.weapon_effects, "Weapon effects");
                    ui.checkbox(&mut controls.shadows, "Character shadows");
                    ui.checkbox(&mut controls.collision, "Camera collision");
                    ui.checkbox(&mut controls.debug.collision, "Collision faces");
                    ui.checkbox(&mut controls.debug.cells, "Cell grid");
                    ui.checkbox(&mut controls.debug.areas, "Event area outlines");
                    ui.checkbox(&mut controls.wireframe, "Wireframe");
                });
            });
        WorldControlEdits {
            hour: time_changed.then_some(hour),
            clock_scale_changed: scale_changed,
            weather: weather_changed.then_some(weather),
        }
    })
}

fn preset_name(preset: &cs_formats::environment::Preset) -> String {
    use cs_formats::environment::Role;
    let role = match preset.role {
        Role::Base => "Base",
        Role::Clear => "Clear",
        Role::Wet => "Wet",
    };
    format!("{} {role}", preset.id)
}
