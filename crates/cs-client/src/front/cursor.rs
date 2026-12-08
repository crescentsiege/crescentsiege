//! Hardware cursors, playback and held cursor states (UIS-071, UIS-072).

use std::{
    collections::{BTreeMap, HashMap},
    fmt::Display,
    time::Duration,
};

use cs_formats::cursor::{CursorShape, CursorState};
use cs_profile::{
    ProfileSource,
    engine::cursors::{CursorEntry, CursorImage, CursorMap, CursorPixels},
};
use cs_ui::cursor::{CursorMode, SystemCursor, UiCursor};

type CursorKey = (Option<u32>, CursorState);

#[derive(Debug)]
enum SystemEntry {
    Static(SystemCursor),
    Animation(Vec<(SystemCursor, Duration)>),
}

/// Cursor states owned by the client and the OS cursor entries resolved at profile load.
#[derive(Debug, Default)]
pub struct FrontCursor {
    system: HashMap<CursorKey, SystemEntry>,
    state: CursorState,
    repair: Option<CursorState>,
    targeting: bool,
    picked: bool,
    auto_attack: bool,
    drag_hidden: bool,
    gm_hidden: bool,
    animation: Option<(CursorState, CursorKey)>,
    animation_elapsed: Duration,
}

impl FrontCursor {
    /// Repair ready and pending share the same hold.
    pub fn set_repair(&mut self, state: Option<CursorState>) {
        self.repair = state.filter(|state| matches!(state, CursorState::Repair | CursorState::Repairing));
    }

    pub fn set_targeting(&mut self, active: bool) {
        self.targeting = active;
    }

    /// Call when a status pick sends its request.
    pub fn skill_picked(&mut self) {
        self.targeting = false;
        self.state = CursorState::Normal;
        self.picked = true;
        self.animation = None;
    }

    pub fn state(&self) -> CursorState {
        if self.targeting {
            CursorState::SkillTarget
        } else if let Some(repair) = self.repair {
            repair
        } else if self.picked {
            CursorState::SkillPicked
        } else {
            self.state
        }
    }

    pub fn left_button(&mut self, down: bool) {
        self.set_base_state(if down {
            CursorState::Click
        } else {
            CursorState::Normal
        });
    }

    pub fn set_auto_attack(&mut self, active: bool) {
        if std::mem::replace(&mut self.auto_attack, active) != active {
            self.set_base_state(if active {
                CursorState::Attack
            } else {
                CursorState::Normal
            });
        }
    }

    pub fn toggle_auto_attack(&mut self) {
        self.set_auto_attack(!self.auto_attack);
    }

    pub fn right_release(&mut self) {
        if self.auto_attack {
            self.set_base_state(CursorState::Attack);
        }
    }

    pub fn set_drag_hidden(&mut self, hidden: bool) {
        self.drag_hidden = hidden;
    }

    pub(super) fn hidden(&self) -> bool {
        self.drag_hidden || self.gm_hidden
    }

    pub fn toggle_gm_hidden(&mut self) {
        self.gm_hidden = !self.gm_hidden;
    }

    pub fn leave_world(&mut self) {
        self.repair = None;
        self.targeting = false;
        self.picked = false;
        self.auto_attack = false;
        self.drag_hidden = false;
        self.gm_hidden = false;
        self.state = CursorState::Normal;
        self.animation = None;
    }

    fn set_base_state(&mut self, state: CursorState) {
        if self.repair.is_none() && !self.targeting && !self.picked {
            self.state = state;
        }
    }

    pub(super) fn apply(&mut self, ui: &mut UiCursor, elapsed: Duration) {
        ui.hidden = self.hidden();
        ui.system_override = match ui.mode {
            CursorMode::System => Some(self.sample_system(ui.nation, elapsed)),
            CursorMode::Image => {
                self.picked = false;
                self.animation = None;
                None
            }
        };
        ui.state = self.state();
    }

    fn sample_system(&mut self, nation: Option<u32>, elapsed: Duration) -> SystemCursor {
        loop {
            let state = self.state();
            let picked = state == CursorState::SkillPicked;
            let entry = self
                .system
                .get_key_value(&(nation, state))
                .or_else(|| self.system.get_key_value(&(None, state)))
                .or_else(|| self.system.get_key_value(&(nation, CursorState::Normal)))
                .or_else(|| self.system.get_key_value(&(None, CursorState::Normal)));
            match entry {
                Some((key, SystemEntry::Animation(frames)))
                    if !picked || key.1 == CursorState::SkillPicked =>
                {
                    advance_animation(
                        &mut self.animation,
                        &mut self.animation_elapsed,
                        (state, *key),
                        elapsed,
                    );
                    let period: Duration = frames.iter().map(|(_, time)| *time).sum();
                    if picked {
                        if self.animation_elapsed < period {
                            return animation_frame(frames, self.animation_elapsed);
                        }
                    } else {
                        let phase = self.animation_elapsed.as_nanos() % period.as_nanos();
                        let phase =
                            Duration::new((phase / 1_000_000_000) as u64, (phase % 1_000_000_000) as u32);
                        return animation_frame(frames, phase);
                    }
                }
                other if !picked => {
                    self.animation = None;
                    return match other {
                        Some((_, SystemEntry::Static(cursor))) => *cursor,
                        _ => SystemCursor::default(),
                    };
                }
                _ => {}
            }
            self.picked = false;
            self.animation = None;
        }
    }
}

fn advance_animation(
    animation: &mut Option<(CursorState, CursorKey)>,
    clock: &mut Duration,
    key: (CursorState, CursorKey),
    elapsed: Duration,
) {
    if *animation == Some(key) {
        *clock = clock.saturating_add(elapsed);
    } else {
        *animation = Some(key);
        *clock = Duration::ZERO;
    }
}

fn animation_frame(frames: &[(SystemCursor, Duration)], mut elapsed: Duration) -> SystemCursor {
    for &(cursor, time) in frames {
        if elapsed < time {
            return cursor;
        }
        elapsed = elapsed.saturating_sub(time);
    }
    SystemCursor::default()
}

/// Make each distinct texture/hotspot once and retain the configured fallback per entry.
pub fn load_system_cursors<T, E: Display>(
    map: &CursorMap,
    source: &dyn ProfileSource,
    mut create: impl FnMut(CursorPixels, [u32; 2]) -> Result<T, E>,
    mut refused: impl FnMut(&CursorImage, &E),
) -> Result<(FrontCursor, Vec<T>), String> {
    let mut handles = Vec::new();
    let mut seen = BTreeMap::new();
    let mut logged = false;
    let mut bind = |image: &CursorImage, fallback: CursorShape| -> Result<_, String> {
        let id = if let Some(&id) = seen.get(image) {
            id
        } else {
            let pixels = image.load(source)?;
            let id = match create(pixels, image.hotspot) {
                Ok(handle) => {
                    let id = handles.len();
                    handles.push(handle);
                    Some(id)
                }
                Err(error) => {
                    if !logged {
                        refused(image, &error);
                        logged = true;
                    }
                    None
                }
            };
            seen.insert(image.clone(), id);
            id
        };
        Ok(SystemCursor {
            image: id,
            shape: fallback,
        })
    };
    let mut cursors = HashMap::new();
    for (&key, entry) in map.entries() {
        let cursor = match entry {
            CursorEntry::Shape(shape) => SystemEntry::Static(SystemCursor {
                shape: *shape,
                image: None,
            }),
            CursorEntry::Image { image, shape } => SystemEntry::Static(bind(image, *shape)?),
            CursorEntry::Animation { frames, shape } => {
                let frames = frames
                    .iter()
                    .map(|frame| Ok((bind(&frame.image, *shape)?, frame.time)))
                    .collect::<Result<_, String>>()?;
                SystemEntry::Animation(frames)
            }
        };
        cursors.insert(key, cursor);
    }
    Ok((
        FrontCursor {
            system: cursors,
            ..FrontCursor::default()
        },
        handles,
    ))
}

#[cfg(test)]
mod tests {

    use cs_formats::{
        layout::Rect,
        texture::{
            self, ColorSpace, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape, WriteTexture,
        },
    };
    use cs_profile::{
        MemorySource, Profile,
        engine::{
            engine_tables, profile_schema,
            ui::{CURSORS_FILE, has_cursor_layout},
        },
    };
    use cs_ui::{ImePurpose, UiPlatform};

    use super::*;

    #[derive(Debug, PartialEq, Eq)]
    enum Shown {
        Shape(CursorShape),
        Image(usize),
    }

    #[derive(Default)]
    struct Platform(Vec<Shown>);

    impl UiPlatform for Platform {
        fn set_ime_allowed(&mut self, _: bool) {}
        fn set_ime_purpose(&mut self, _: ImePurpose) {}
        fn set_ime_cursor_area(&mut self, _: Rect) {}
        fn clipboard_text(&mut self) -> Option<String> {
            None
        }
        fn set_clipboard_text(&mut self, _: &str) {}

        fn set_cursor_shape(&mut self, shape: CursorShape) {
            self.0.push(Shown::Shape(shape));
        }

        fn set_custom_cursor(&mut self, id: usize, _: CursorShape) {
            self.0.push(Shown::Image(id));
        }
    }

    #[test]
    fn t_uis_06_hardware_cursors_hold_and_play_a_status_pick_once() {
        let map = CursorMap::from_document(&toml::from_str(
            "[shared]
            normal = 'default'
            click = {image='cursors/a.ktx2', hotspot=[3,6], shape='pointer'}
            skill_target = {frames=[{image='cursors/a.ktx2', hotspot=[3,6], time=0.05}, {image='cursors/b.ktx2', time=0.05}]}
            skill_picked = {frames=[{image='cursors/b.ktx2', time=0.05}, {image='cursors/c.ktx2', time=0.05}], shape='wait'}
            [nations.2]
            normal = {image='cursors/d.ktx2', shape='crosshair'}",
        ).unwrap()).unwrap();
        let mut source = MemorySource::new();
        for (id, byte) in [('a', 1), ('b', 2), ('c', 3), ('d', 4)] {
            let texture = texture::write(&WriteTexture {
                info: TextureInfo {
                    width: 32,
                    height: 32,
                    shape: TextureShape::D2,
                    payload: Payload::Native(PixelFormat::Rgba8),
                    color_space: ColorSpace::Srgb,
                    color_primaries: 1,
                    premultiplied_alpha: false,
                    metadata: Default::default(),
                },
                supercompression: Supercompression::None,
                levels: &[&[byte; 32 * 32 * 4]],
                global_data: &[],
            })
            .unwrap();
            source.insert(format!("cursors/{id}.ktx2"), texture);
        }
        let (mut cursor, handles) = load_system_cursors(
            &map,
            &source,
            |pixels, hotspot| {
                assert_eq!((pixels.width, pixels.height), (32, 32));
                Ok::<_, String>((pixels.rgba[0], hotspot))
            },
            |_, _| unreachable!(),
        )
        .unwrap();
        assert_eq!(handles, [(1, [3, 6]), (2, [0, 0]), (3, [0, 0]), (4, [0, 0])]);

        let mut ui = UiCursor::default();
        let mut platform = Platform::default();
        let mut check = |cursor: &mut FrontCursor, ui: &mut UiCursor, ms, expected| {
            cursor.apply(ui, Duration::from_millis(ms));
            ui.update(None, &mut platform);
            let shown = match platform.0.pop().unwrap() {
                Shown::Image(id) => Shown::Image(usize::from(handles[id].0)),
                shape => shape,
            };
            assert_eq!(shown, expected);
        };

        check(&mut cursor, &mut ui, 0, Shown::Shape(CursorShape::Default));
        cursor.left_button(true);
        check(&mut cursor, &mut ui, 0, Shown::Image(1));
        cursor.left_button(false);
        check(&mut cursor, &mut ui, 0, Shown::Shape(CursorShape::Default));
        cursor.set_auto_attack(true);
        check(&mut cursor, &mut ui, 0, Shown::Shape(CursorShape::Default));
        ui.nation = Some(2);
        check(&mut cursor, &mut ui, 0, Shown::Image(4));
        cursor.left_button(false);
        check(&mut cursor, &mut ui, 0, Shown::Image(4));
        cursor.left_button(true);
        check(&mut cursor, &mut ui, 0, Shown::Image(1));

        cursor.set_repair(Some(CursorState::Repair));
        cursor.left_button(false);
        cursor.set_auto_attack(false);
        assert_eq!(cursor.state(), CursorState::Repair);
        check(&mut cursor, &mut ui, 0, Shown::Image(4));
        cursor.set_repair(Some(CursorState::Repairing));
        cursor.left_button(true);
        cursor.set_auto_attack(true);
        cursor.right_release();
        assert_eq!(cursor.state(), CursorState::Repairing);
        check(&mut cursor, &mut ui, 0, Shown::Image(4));
        cursor.set_repair(None);
        assert_eq!(cursor.state(), CursorState::Click);
        check(&mut cursor, &mut ui, 0, Shown::Image(1));

        cursor.set_targeting(true);
        cursor.left_button(false);
        cursor.set_auto_attack(false);
        check(&mut cursor, &mut ui, 0, Shown::Image(1));
        check(&mut cursor, &mut ui, 50, Shown::Image(2));
        check(&mut cursor, &mut ui, 50, Shown::Image(1));
        cursor.set_drag_hidden(true);
        check(&mut cursor, &mut ui, 0, Shown::Shape(CursorShape::Hidden));
        cursor.set_drag_hidden(false);
        assert_eq!(cursor.state(), CursorState::SkillTarget);
        cursor.set_targeting(false);
        assert_eq!(cursor.state(), CursorState::Click);

        cursor.skill_picked();
        check(&mut cursor, &mut ui, 0, Shown::Image(2));
        check(&mut cursor, &mut ui, 49, Shown::Image(2));
        check(&mut cursor, &mut ui, 1, Shown::Image(3));
        check(&mut cursor, &mut ui, 49, Shown::Image(3));
        check(&mut cursor, &mut ui, 1, Shown::Image(4));
        assert_eq!(cursor.state(), CursorState::Normal);
        cursor.system.insert(
            (Some(2), CursorState::SkillPicked),
            SystemEntry::Static(SystemCursor {
                shape: CursorShape::Wait,
                image: None,
            }),
        );
        cursor.skill_picked();
        check(&mut cursor, &mut ui, 0, Shown::Image(4));

        let mut refusals = 0;
        let (mut cursor, _) =
            load_system_cursors::<(), _>(&map, &source, |_, _| Err("refused"), |_, _| refusals += 1).unwrap();
        assert_eq!(refusals, 1);
        cursor.left_button(true);
        cursor.apply(&mut ui, Duration::ZERO);
        ui.update(None, &mut platform);
        cursor.skill_picked();
        cursor.apply(&mut ui, Duration::ZERO);
        ui.update(None, &mut platform);
        cursor.apply(&mut ui, Duration::from_millis(100));
        ui.update(None, &mut platform);
        assert_eq!(
            platform.0,
            [
                Shown::Shape(CursorShape::Pointer),
                Shown::Shape(CursorShape::Wait),
                Shown::Shape(CursorShape::Crosshair),
            ]
        );
    }

    #[test]
    fn t_uis_06_image_mode_needs_a_cursor_layout() {
        use crate::settings::store::SettingsStore;
        let schema = profile_schema().unwrap();
        let tables = engine_tables().unwrap();
        let source = MemorySource::new()
            .with_deferred_references()
            .with(
                cs_profile::MANIFEST_ID,
                "name='test'\nversion='1.0.0'\nprofile_api='1.0'",
            )
            .with(CURSORS_FILE, "[shared]\nnormal='pointer'");
        let profile = Profile::load(&source, &schema, &tables).unwrap();
        assert!(!has_cursor_layout(&profile));
        let mut store = SettingsStore::in_memory(&profile, false);
        store.commit("interface.cursor", "image".into()).unwrap();
        assert_eq!(
            store.effective("interface.cursor").unwrap().value.as_str(),
            Some("system")
        );
        let empty = source
            .clone()
            .with("profile/ui/windows.toml", "[cursor]\nlayout={}");
        let profile = Profile::load(&empty, &schema, &tables).unwrap();
        assert!(!has_cursor_layout(&profile));
        let source = source.with("profile/ui/windows.toml", "[cursor]\nlayout='ui/cursor.cslayout'");
        let profile = Profile::load(&source, &schema, &tables).unwrap();
        assert!(has_cursor_layout(&profile));
        store.install_profile(&profile);
        store.commit("interface.cursor", "image".into()).unwrap();
        assert_eq!(
            store.effective("interface.cursor").unwrap().value.as_str(),
            Some("image")
        );
    }
}
