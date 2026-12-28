//! UI-first input routing and the front runtime's window requests (INP-021 to INP-027).

use std::{collections::BTreeSet, time::Duration};

use cs_formats::layout::WindowStyle;
use cs_platform::{
    input::{
        ButtonState, CursorPosition, InputEvent, KeyCode, KeyEvent, KeyLocation, LogicalKey, MouseButton,
        NamedKey, PhysicalKey,
    },
    window::{CursorGrab, WindowEvent, raw_drag_motion},
};
use cs_profile::{Profile, ProfileValue};
use cs_ui::{
    KeyRoute, KeyStage, UiBehaviour, UiEvent, UiFrame, UiPlatform, UiRuntime,
    input::{KeyboardEvent, MouseButtonState, UiInput},
    windows::{WindowId, WindowManager},
};
use toml::Value;

pub use super::bindings::MovementKeys;
use super::{
    bindings::{ActionContext, Bindings},
    keys::KeyStates,
};
use crate::{front::ScreenAction, settings::store::SettingsStore};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum CursorConfinement {
    Never,
    #[default]
    Fullscreen,
    Always,
}

impl CursorConfinement {
    pub fn grab(self, fullscreen: bool) -> CursorGrab {
        if self == Self::Always || (self == Self::Fullscreen && fullscreen) {
            CursorGrab::Confined
        } else {
            CursorGrab::None
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum DragMotion {
    Cursor,
    #[default]
    Raw,
}

/// Frame-applied INP-150 settings for the input, camera and screenshot consumers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InputSettings {
    pub mouse_scale: f32,
    pub wheel_scale: f32,
    pub invert_pitch: bool,
    pub hold_cursor_on_drag: bool,
    pub drag_motion: DragMotion,
    pub edge_turn: bool,
    pub confine_cursor: CursorConfinement,
    pub screenshot_hide_ui: bool,
}

impl Default for InputSettings {
    fn default() -> Self {
        Self {
            mouse_scale: 1.0,
            wheel_scale: 1.0,
            invert_pitch: false,
            hold_cursor_on_drag: true,
            drag_motion: DragMotion::Raw,
            edge_turn: true,
            confine_cursor: CursorConfinement::Fullscreen,
            screenshot_hide_ui: false,
        }
    }
}

impl InputSettings {
    fn scale_drag(self, delta: [f64; 2]) -> [f64; 2] {
        let [dx, dy] = delta.map(|component| component * f64::from(self.mouse_scale));
        [dx, if self.invert_pitch { -dy } else { dy }]
    }

    fn read<'a>(value: impl Fn(&str) -> Option<&'a Value>) -> Self {
        let default = Self::default();
        let scale = |key| {
            value(key)
                .and_then(|v| v.as_float().or_else(|| v.as_integer().map(|n| n as f64)))
                .unwrap_or(1.0) as f32
        };
        let boolean = |key, fallback| value(key).and_then(|v| v.as_bool()).unwrap_or(fallback);
        Self {
            mouse_scale: scale("input.mouse_scale"),
            wheel_scale: scale("input.wheel_scale"),
            invert_pitch: boolean("input.invert_pitch", default.invert_pitch),
            hold_cursor_on_drag: boolean("input.hold_cursor_on_drag", default.hold_cursor_on_drag),
            drag_motion: match value("input.drag_motion").and_then(Value::as_str) {
                Some("cursor") => DragMotion::Cursor,
                _ => DragMotion::Raw,
            },
            edge_turn: boolean("input.edge_turn", default.edge_turn),
            confine_cursor: match value("input.confine_cursor").and_then(Value::as_str) {
                Some("never") => CursorConfinement::Never,
                Some("always") => CursorConfinement::Always,
                _ => default.confine_cursor,
            },
            screenshot_hide_ui: boolean("screenshot.hide_ui", default.screenshot_hide_ui),
        }
    }
}

/// Gameplay state relevant to the router. The world host owns the camera and target effects.
#[derive(Debug, Default)]
pub struct WorldInput {
    pub zone_camera_flight: bool,
    pub skill_targeting: bool,
    pub ground_aiming: bool,
    pub gm_level: u8,
    pub free_camera: bool,
}

#[derive(Debug, Default)]
pub struct RoutedInput {
    pub actions: Vec<String>,
    pub world_handlers: bool,
    pub camera_during_block: bool,
    pub mouse: WorldMouse,
    /// The movement keys' own states and gate (INP-076, Q-1591). `None` (an input built without
    /// the bindings) reads them from `actions` and the routed left button, with the gate open.
    pub movement: Option<MovementKeys>,
}

impl RoutedInput {
    pub fn movement_keys(&self) -> MovementKeys {
        self.movement.unwrap_or_else(|| {
            let action = |name: &str| self.actions.iter().any(|action| action == name);
            let left = self.mouse.left;
            MovementKeys {
                forward: action("move_forward"),
                back: action("move_back"),
                auto_run: action("auto_run"),
                gated: false,
                left: self.world_handlers && (left.held || left.press),
            }
        })
    }
}

#[derive(Debug, Default)]
pub struct WorldMouse {
    pub cursor: Option<CursorPosition>,
    pub left: MouseButtonState,
    pub middle: MouseButtonState,
    pub right: MouseButtonState,
    pub wheel: [f32; 2],
    /// Relative motion after applying the player's mouse scale and pitch direction.
    pub drag_delta: [f64; 2],
    pub turn_at_edge: bool,
    pub pause_half_turn: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowRequest {
    CloseWorld { open_exit_menu: bool },
    Quit,
    FocusLossExit,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum UiScope {
    Disabled,
    Front,
    Login(Option<crate::front::screens::login::LoginTab>),
    World,
}

/// The F5 input state shared by scripted and windowed front hosts.
#[derive(Debug)]
pub struct ClientInput {
    pub keys: KeyStates,
    pub settings: InputSettings,
    pub world: WorldInput,
    pub frame: RoutedInput,
    bindings: Bindings,
    developer: bool,
    rebinding: bool,
    blocking_windows: Vec<String>,
    hud_restore: Option<Vec<cs_profile::engine::ui::RestoreWindow>>,
    pub(crate) hud_restore_context: HudRestoreContext,
    hide_all_blocked_by: Vec<String>,
    screenshot_blocked_windows: Vec<String>,
    gm_level: u8,
    close_opens_exit_menu: bool,
    focus_loss_exit: bool,
    focused: bool,
    hidden_hud: Option<Vec<WindowId>>,
    drag_motion: [f64; 2],
    /// The frame's raw motion during a right drag, `None` when it brought none.
    drag_raw: Option<[f64; 2]>,
    drag_cursor: Option<CursorPosition>,
    right_press: Option<CursorPosition>,
    middle_released: bool,
    cursor_hold: Option<CursorPosition>,
    /// Whether the cursor was held when the frame began, before a right press or release ended the hold.
    held_at_frame_start: bool,
    /// TST-050 (dev): while a played sequence traces hotkey presses, the `hotkey:N` bindings whose key went down and
    /// gave no action, with why ([`Bindings::hotkey_misses`]).
    #[cfg(feature = "dev")]
    hotkey_misses: Option<Vec<String>>,
    /// Actions pressed without a key (HUD-118's `input`, Q-2057), routed with the next frame's key presses.
    presses: Vec<String>,
    /// The windows whose missing `close_button` was warned (LAY-040, Q-2471).
    close_buttons_warned: BTreeSet<String>,
}

#[derive(Debug, Default)]
pub(crate) struct HudRestoreContext {
    pub party_members: usize,
    pub party_showing: bool,
    pub target: bool,
    pub familiar: bool,
    pub tracker: bool,
    /// A top notice is queued or fading (HUD-136); without one the strip stays hidden.
    pub top_notice: bool,
}

impl HudRestoreContext {
    fn matches(&self, condition: cs_profile::engine::ui::RestoreCondition) -> bool {
        use cs_profile::engine::ui::RestoreCondition;
        match condition {
            RestoreCondition::Target => self.target,
            RestoreCondition::Familiar => self.familiar,
            RestoreCondition::PartyMin(count) => self.party_members >= count as usize,
        }
    }

    fn allows(&self, name: &str) -> bool {
        match name {
            "party" => self.party_showing,
            "target_bar" => self.target,
            "familiar_vitals" | "familiar_bar" => self.familiar,
            "quest_tracker" => self.tracker,
            "top_notice" => self.top_notice,
            _ => true,
        }
    }
}

impl ClientInput {
    pub fn new(profile: &Profile, developer: bool) -> Self {
        let fallback;
        let schema = if let Some(settings) = profile.settings() {
            &settings.schema
        } else {
            fallback = cs_profile::settings_schema::schema(profile);
            &fallback
        };
        let defaults = |key: &str| {
            profile
                .settings()
                .and_then(|settings| settings.locked.get(key))
                .or_else(|| schema.get(key).and_then(|row| row.default.as_ref()))
        };
        let settings = InputSettings::read(defaults);
        let mut bindings = Bindings::new(profile);
        bindings.apply(defaults("input.bindings"));
        Self {
            keys: KeyStates::default(),
            settings,
            world: WorldInput::default(),
            frame: RoutedInput::default(),
            bindings,
            developer,
            rebinding: profile.bool("controls.rebinding").unwrap_or(true),
            blocking_windows: window_list(profile, "controls.blocking_windows"),
            hud_restore: cs_profile::engine::ui::hide_all_restore(profile),
            hud_restore_context: HudRestoreContext::default(),
            hide_all_blocked_by: window_list(profile, "controls.hide_all_blocked_by"),
            screenshot_blocked_windows: window_list(profile, "screenshot.blocked_windows"),
            gm_level: profile.int("controls.gm_level").unwrap_or(1) as u8,
            close_opens_exit_menu: profile.bool("controls.close_opens_exit_menu").unwrap_or(true),
            focus_loss_exit: profile.str("controls.focus_loss_exit") == Some("fullscreen"),
            focused: true,
            hidden_hud: None,
            drag_motion: [0.0; 2],
            drag_raw: None,
            drag_cursor: None,
            right_press: None,
            middle_released: false,
            cursor_hold: None,
            held_at_frame_start: false,
            #[cfg(feature = "dev")]
            hotkey_misses: None,
            presses: Vec::new(),
            close_buttons_warned: BTreeSet::new(),
        }
    }

    /// TST-050 (dev): starts tracing the `hotkey:N` presses that give no action.
    #[cfg(feature = "dev")]
    pub(crate) fn trace_hotkey_misses(&mut self) {
        self.hotkey_misses.get_or_insert_with(Vec::new);
    }

    /// TST-050 (dev): the traced misses since the last call, and each `hotkey:N` action routed since (as
    /// `hotkey:N: pressed`).
    #[cfg(feature = "dev")]
    pub(crate) fn take_hotkey_misses(&mut self) -> Vec<String> {
        self.hotkey_misses
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    /// Applies the settings store's frame snapshot. Poll the store before calling this at F1.
    pub fn apply_settings(&mut self, store: &SettingsStore) {
        self.settings = InputSettings::read(|key| store.applied(key));
        if self.rebinding {
            self.bindings.apply(store.applied("input.bindings"));
        }
    }

    pub fn hud_hidden(&self) -> bool {
        self.hidden_hud.is_some()
    }

    pub(crate) fn leave_world(&mut self) {
        self.hidden_hud = None;
        self.presses.clear();
        // The GM level is the account's (`LoginOk`), not the world's: a zone change leaves and re-enters the world
        // without a new login, and HUD-117's GM lines must still go out after it.
        self.world = WorldInput {
            gm_level: self.world.gm_level,
            ..WorldInput::default()
        };
        self.right_press = None;
        self.drag_cursor = None;
        self.cursor_hold = None;
    }

    /// The platform buffers its synthetic releases before delivering the focus notification.
    pub fn window_event(
        &mut self,
        event: &WindowEvent,
        in_world: bool,
        fullscreen: bool,
    ) -> Option<WindowRequest> {
        match *event {
            WindowEvent::CloseRequested => Some(if in_world {
                WindowRequest::CloseWorld {
                    open_exit_menu: self.close_opens_exit_menu,
                }
            } else {
                WindowRequest::Quit
            }),
            WindowEvent::FocusChanged { focused } => {
                let was_focused = std::mem::replace(&mut self.focused, focused);
                if !focused {
                    self.right_press = None;
                    self.drag_cursor = None;
                    self.cursor_hold = None;
                }
                (was_focused && !focused && in_world && fullscreen && self.focus_loss_exit)
                    .then_some(WindowRequest::FocusLossExit)
            }
            _ => None,
        }
    }

    /// Reads the frame's right-drag motion. With `raw` drag motion a frame without raw motion reads the cursor's
    /// movement instead, never both (PLAT-022, INP-111).
    pub(crate) fn collect_motion(&mut self, events: &[InputEvent]) {
        let mut raw: Option<[f64; 2]> = None;
        let mut cursor_delta = [0.0; 2];
        let mut cursor = self.cursor_hold.or(self.drag_cursor);
        self.held_at_frame_start = self.cursor_hold.is_some();
        for event in events {
            match *event {
                InputEvent::RawMotion { dx, dy } if self.right_press.is_some() => {
                    let sum = raw.get_or_insert([0.0; 2]);
                    sum[0] += dx;
                    sum[1] += dy;
                }
                InputEvent::MouseButton {
                    button: MouseButton::Right,
                    state,
                    position,
                    ..
                } => {
                    self.right_press = (state == ButtonState::Pressed).then_some(position);
                    self.cursor_hold = None;
                    cursor = self.right_press;
                    raw = None;
                    cursor_delta = [0.0; 2];
                }
                InputEvent::CursorMoved(position) if self.right_press.is_some() => {
                    if let Some(last) = cursor.replace(position) {
                        cursor_delta[0] += position.x - last.x;
                        cursor_delta[1] += position.y - last.y;
                    }
                }
                InputEvent::MouseButton {
                    button: MouseButton::Middle,
                    state: ButtonState::Released,
                    synthetic: false,
                    ..
                } => self.middle_released = true,
                _ => {}
            }
        }
        self.drag_cursor = cursor;
        self.drag_raw = raw;
        self.drag_motion = match self.settings.drag_motion {
            DragMotion::Cursor => cursor_delta,
            DragMotion::Raw => raw_drag_motion(raw, cursor_delta),
        };
    }

    /// The position the window should hold until the camera drag ends.
    pub fn cursor_hold(&self) -> Option<CursorPosition> {
        self.cursor_hold
    }

    /// Takes the cursor movement the platform measured during the hold, which the input events no longer carry.
    /// With `raw` drag motion it replaces only a frame without raw motion. Outside a hold the platform measures
    /// motion only for a drag by a device that reports positions, from the press on: the difference between its
    /// positions, which replaces the cursor's movement in either kind, press frame included (PLAT-022, Q-2296).
    pub(crate) fn apply_held_cursor_motion(&mut self, delta: [f64; 2]) {
        let mouse = &mut self.frame.mouse;
        let held = self.cursor_hold.is_some() && !mouse.right.press;
        let free = self.cursor_hold.is_none() && !self.held_at_frame_start;
        if mouse.right.held && (held || free) {
            let delta = match self.settings.drag_motion {
                DragMotion::Cursor => delta,
                DragMotion::Raw => raw_drag_motion(self.drag_raw, delta),
            };
            mouse.drag_delta = self.settings.scale_drag(delta);
        }
    }

    pub(crate) fn update_cursor_hold(&mut self, camera_accepts_drag: bool) {
        let mouse = &mut self.frame.mouse;
        if !self.settings.hold_cursor_on_drag || !camera_accepts_drag || !self.focused || !mouse.right.held {
            self.cursor_hold = None;
        } else if mouse.drag_delta != [0.0; 2] {
            self.cursor_hold = self.right_press;
        }
        if let Some(position) = self.cursor_hold {
            mouse.cursor = Some(position);
            mouse.turn_at_edge = false;
        }
    }

    pub(crate) fn run_ui(
        &mut self,
        ui: &mut UiRuntime,
        mut input: UiInput,
        elapsed: Duration,
        platform: &mut dyn UiPlatform,
        behaviour: &mut impl UiBehaviour,
        (scope, trade_active, mut settings_escape, mut item_key): (
            UiScope,
            bool,
            impl FnMut(&mut WindowManager, EscapeFront) -> bool,
            impl FnMut(&KeyboardEvent, &mut WindowManager) -> bool,
        ),
    ) -> UiFrame {
        // A real middle release is kept until the sampled release shows it: a click shorter than a frame shows its
        // release on the next frame (UIS-010).
        let middle_release = input.middle.release;
        let mut escape_down = self.keys.last_down(PhysicalKey::Code(KeyCode::Escape));
        input.keyboard.retain(|event| {
            let KeyboardEvent::Key(key) = event else {
                return true;
            };
            if key.physical != PhysicalKey::Code(KeyCode::Escape) {
                return true;
            }
            match key.state {
                ButtonState::Released => {
                    escape_down = false;
                    true
                }
                ButtonState::Pressed if !key.repeat && !key.synthetic => {
                    !std::mem::replace(&mut escape_down, true)
                }
                ButtonState::Pressed => false,
            }
        });
        let unrouted_keys = if scope == UiScope::Disabled {
            let keyboard = std::mem::take(&mut input.keyboard);
            input = UiInput {
                cursor: input.cursor,
                ..UiInput::default()
            };
            Some(keyboard)
        } else {
            None
        };
        let in_world = scope == UiScope::World;
        let mut frame =
            ui.frame_sampled_with_key_hook(input, elapsed, platform, behaviour, |key, windows, stage| {
                match stage {
                    KeyStage::BeforeWindow => in_world && escape_press(key) && self.world_escape(windows),
                    KeyStage::FocusedWindow => focused_window_key(scope, key, windows, &mut item_key),
                    KeyStage::AfterWindow => {
                        escape_press(key)
                            && (settings_escape(windows, EscapeFront::of(windows))
                                || (in_world
                                    && windows.keyboard_target().is_some_and(|id| {
                                        // INP-025 also closes a focused window with a priority entry.
                                        Some(id) == windows.focused_target() && windows.hide(id)
                                    })))
                    }
                }
            });
        if let Some(keyboard) = unrouted_keys {
            frame.unhandled_keyboard.clone_from(&keyboard);
            frame.key_routes.resize(keyboard.len(), KeyRoute::Unhandled);
            frame.input.keyboard = keyboard;
        }
        // Window focus persists over the world. A focused window still takes wheel input
        // over its layout, or anywhere when it has exclusive mouse input.
        if in_world
            && frame.camera_wheel == [0.0; 2]
            && frame.input.wheel != [0.0; 2]
            && ui.messages.focused().is_none()
            && !ui
                .windows
                .focused()
                .and_then(|id| ui.windows.window(id))
                .is_some_and(|window| window.has_style(WindowStyle::ExclusiveMouse))
            && !ui
                .windows
                .focused_target()
                .and_then(|id| ui.windows.window(id))
                .is_some_and(|window| {
                    window.has_style(WindowStyle::ExclusiveMouse)
                        || frame
                            .input
                            .cursor
                            .is_some_and(|point| window.tree.hit_root(point))
                })
        {
            frame.camera_wheel = frame.input.wheel;
        }
        self.finish_frame(ui, &frame, in_world, trade_active);
        self.middle_released &= !middle_release;
        ui.boxes_hidden = self.hud_hidden();
        frame
    }

    fn finish_frame(&mut self, ui: &mut UiRuntime, frame: &UiFrame, in_world: bool, trade_active: bool) {
        self.keys.sample(frame);
        if !self.focused {
            self.keys.release_all();
        }
        let trade_blocks = trade_active
            && self
                .blocking_windows
                .iter()
                .any(|name| name == crate::items::trade::NAME);
        let world_handlers = in_world
            && !self.world.zone_camera_flight
            && !trade_blocks
            && !visible(&ui.windows, &self.blocking_windows);
        let typing = ui.typing_chat_or_command();
        let text_entry_focused = if typing {
            true
        } else if let Some(message) = ui.messages.focused() {
            ui.box_keys_enabled && message.tree.focused_entry().is_some()
        } else {
            ui.windows
                .focused_target()
                .and_then(|id| ui.windows.window(id))
                .is_some_and(|window| window.tree.focused_entry().is_some())
        };
        let context = ActionContext {
            world_handlers: world_handlers && self.focused,
            text_entry_focused,
            chat_entry_focused: typing,
            gm: self.world.gm_level >= self.gm_level,
            free_camera: self.world.free_camera,
            developer: self.developer,
        };
        let mut actions = self.bindings.actions(&self.keys, context);
        for action in std::mem::take(&mut self.presses) {
            if !actions.contains(&action) && self.bindings.press_allowed(&action, context) {
                actions.push(action);
            }
        }
        #[cfg(feature = "dev")]
        if let Some(misses) = &mut self.hotkey_misses {
            misses.extend(
                actions
                    .iter()
                    .filter(|action| action.starts_with("hotkey:"))
                    .map(|action| format!("{action}: pressed")),
            );
            misses.extend(self.bindings.hotkey_misses(&self.keys, context, &actions));
        }
        // A focus loss releases the keys (above), which is a release, not a gate.
        let mut movement = self.bindings.movement_keys(
            &self.keys,
            ActionContext {
                world_handlers,
                ..context
            },
        );
        movement.left = in_world && (frame.input.left.held || frame.input.left.press);
        if visible(&ui.windows, &self.screenshot_blocked_windows) {
            actions.retain(|action| action != "screenshot");
        }
        if actions.iter().any(|action| action == "hide_all")
            && !world_map_open(&ui.windows)
            && !visible(&ui.windows, &self.hide_all_blocked_by)
        {
            if self.hud_hidden() {
                self.restore_hud(&mut ui.windows);
            } else {
                self.hidden_hud = Some(ui.windows.visible().map(|(id, _)| id).collect());
                ui.windows.hide_all();
            }
        }
        self.frame = RoutedInput {
            actions,
            world_handlers,
            camera_during_block: in_world && !self.world.zone_camera_flight && !world_handlers,
            mouse: if world_handlers && !trade_active {
                WorldMouse::sample(frame, self.drag_motion, self.settings, self.focused)
            } else if in_world && !self.world.zone_camera_flight {
                WorldMouse {
                    wheel: frame.camera_wheel.map(|delta| delta * self.settings.wheel_scale),
                    pause_half_turn: frame.mouse_used,
                    ..WorldMouse::default()
                }
            } else {
                WorldMouse {
                    pause_half_turn: true,
                    ..WorldMouse::default()
                }
            },
            movement: Some(movement),
        };
        self.frame.mouse.middle.release &= self.focused && self.middle_released;
    }

    /// HUD-118's `input` (Q-2057): the next frame routes `action` as one press of its key, behind its own gate.
    pub(crate) fn press(&mut self, action: String) {
        self.presses.push(action);
    }

    pub(crate) fn exit_menu_action(&self, windows: &WindowManager, open: &mut bool) -> Option<ScreenAction> {
        if *open && !self.hud_hidden() {
            *open = windows.visible().any(|(_, window)| window.name() == "exit_menu");
        }
        self.frame
            .actions
            .iter()
            .any(|action| action == "window:exit_menu")
            .then_some(if *open {
                ScreenAction::ExitMenuCancel
            } else {
                ScreenAction::ExitMenuOpen
            })
    }

    /// LAY-040 (Q-2471): a click on a shown window's `close_button` does what Escape does with that window in front
    /// (INP-025): the window is put in front and gets one Escape through the focused-window keys and the after-window
    /// chain, then the default close. The message boxes, the world rules and the window's `ignores_escape` or
    /// `passes_escape` are left out, so a window that ignores Escape still closes. The key joins the frame's keys,
    /// so the window's own handlers see it as they see an Escape. A `close_button` its layout lacks is ignored,
    /// warned once per window.
    pub(crate) fn close_button_escape(
        &mut self,
        ui: &mut UiRuntime,
        frame: &mut UiFrame,
        scope: UiScope,
        mut settings_escape: impl FnMut(&mut WindowManager, EscapeFront) -> bool,
        mut item_key: impl FnMut(&KeyboardEvent, &mut WindowManager) -> bool,
    ) {
        if scope == UiScope::Disabled {
            return;
        }
        let Some(window) = self.close_button_clicked(&ui.windows, frame) else {
            return;
        };
        let windows = &mut ui.windows;
        windows.focus(window);
        let event = escape_key();
        let route = if focused_window_key(scope, &event, windows, &mut item_key) {
            KeyRoute::Host
        } else if settings_escape(windows, EscapeFront::only(window))
            || (scope == UiScope::World && windows.hide(window))
        {
            KeyRoute::Ui
        } else {
            frame.unhandled_keyboard.push(event.clone());
            KeyRoute::Unhandled
        };
        frame.input.keyboard.push(event);
        frame.key_routes.push(route);
    }

    /// The shown window whose `close_button` the frame clicked. Each shown window's path is resolved every frame, so
    /// one its layout lacks is warned as the window shows, once per window (LAY-040, Q-2471).
    fn close_button_clicked(&mut self, windows: &WindowManager, frame: &UiFrame) -> Option<WindowId> {
        let mut clicked = None;
        for (id, window) in windows.visible() {
            let Some(path) = windows.close_button(window.name()) else {
                continue;
            };
            match window.tree.find(path.split('/')) {
                Some(node) => {
                    if clicked.is_none() && frame.events.contains(&UiEvent::Click { node }) {
                        clicked = Some(id);
                    }
                }
                None => {
                    if self.close_buttons_warned.insert(window.name().to_owned()) {
                        tracing::warn!(
                            window = window.name(),
                            path,
                            "close_button names no control of the window's layout; it is ignored (LAY-040)"
                        );
                    }
                }
            }
        }
        clicked
    }

    fn world_escape(&mut self, windows: &mut WindowManager) -> bool {
        if self.world.skill_targeting || self.world.ground_aiming {
            self.world.skill_targeting = false;
            self.world.ground_aiming = false;
            true
        } else if self.world.zone_camera_flight || visible(windows, &self.blocking_windows) {
            false
        } else if self.hud_hidden()
            && !world_map_open(windows)
            && !visible(windows, &self.hide_all_blocked_by)
        {
            self.restore_hud(windows);
            true
        } else {
            false
        }
    }

    fn restore_hud(&mut self, windows: &mut WindowManager) {
        self.restore_hud_except(windows, &[]);
    }

    pub(crate) fn hide_hud_for_map(
        &mut self,
        windows: &mut WindowManager,
        map: WindowId,
        previous: Vec<WindowId>,
    ) {
        windows.hide_all_except(Some(map), &previous);
        self.hidden_hud.get_or_insert(previous);
    }

    pub(crate) fn restore_hud_after_map(&mut self, windows: &mut WindowManager) {
        self.restore_hud_except(windows, &["minimap", "world_map"]);
    }

    fn restore_hud_except(&mut self, windows: &mut WindowManager, except: &[&str]) {
        let Some(hidden) = self.hidden_hud.take() else {
            return;
        };
        let context = &self.hud_restore_context;
        let allowed = |name: &str| !except.contains(&name) && context.allows(name);
        if let Some(entries) = &self.hud_restore {
            for entry in entries {
                if allowed(&entry.window) && entry.when.iter().all(|&term| context.matches(term)) {
                    for id in windows.instances_named(&entry.window) {
                        windows.show_without_opening(id, true);
                    }
                }
            }
        } else {
            for id in hidden {
                if windows.window(id).is_some_and(|window| {
                    window.hidden_by_hide_all() && window.restore_eligible() && allowed(window.name())
                }) {
                    windows.show_without_opening(id, true);
                }
            }
        }
    }
}

impl WorldMouse {
    pub(crate) fn retain_camera_wheel(&mut self, camera_wheel: [f32; 2]) {
        for (camera, routed) in camera_wheel.into_iter().zip(&mut self.wheel) {
            if camera == 0.0 {
                *routed = 0.0;
            }
        }
    }

    fn sample(frame: &UiFrame, raw_motion: [f64; 2], settings: InputSettings, focused: bool) -> Self {
        let (left, middle, right, raw_motion) = if frame.mouse_used {
            (
                MouseButtonState {
                    release: frame.input.left.release,
                    ..MouseButtonState::default()
                },
                MouseButtonState {
                    release: frame.input.middle.release,
                    ..MouseButtonState::default()
                },
                MouseButtonState::default(),
                [0.0; 2],
            )
        } else {
            (
                frame.input.left,
                frame.input.middle,
                frame.input.right,
                raw_motion,
            )
        };
        Self {
            cursor: frame.input.cursor,
            left,
            middle,
            right,
            wheel: frame.camera_wheel.map(|delta| delta * settings.wheel_scale),
            drag_delta: settings.scale_drag(raw_motion),
            turn_at_edge: settings.edge_turn && focused,
            pause_half_turn: frame.mouse_used,
        }
    }
}

/// The window an Escape is for (INP-025): the focused window and the focused target, which differ while the focused
/// window's popup or priority entry is shown.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EscapeFront {
    pub window: Option<WindowId>,
    pub target: Option<WindowId>,
}

impl EscapeFront {
    fn of(windows: &WindowManager) -> Self {
        Self {
            window: windows.focused(),
            target: windows.focused_target(),
        }
    }

    /// `window` alone in front, as a close button's Escape has it (LAY-040, Q-2471).
    fn only(window: WindowId) -> Self {
        Self {
            window: Some(window),
            target: Some(window),
        }
    }
}

/// INP-025: the focused window's own key handling, before its controls.
fn focused_window_key(
    scope: UiScope,
    key: &KeyboardEvent,
    windows: &mut WindowManager,
    item_key: &mut impl FnMut(&KeyboardEvent, &mut WindowManager) -> bool,
) -> bool {
    match scope {
        UiScope::World => item_key(key, windows),
        UiScope::Login(Some(tab)) => tab.key(key, windows),
        _ => false,
    }
}

/// One Escape press, as the keyboard reports it.
fn escape_key() -> KeyboardEvent {
    KeyboardEvent::Key(KeyEvent {
        physical: PhysicalKey::Code(KeyCode::Escape),
        logical: LogicalKey::Named(NamedKey::Escape),
        location: KeyLocation::Standard,
        state: ButtonState::Pressed,
        repeat: false,
        synthetic: false,
    })
}

pub(crate) fn escape_press(event: &KeyboardEvent) -> bool {
    matches!(event, KeyboardEvent::Key(key) if key.physical == PhysicalKey::Code(KeyCode::Escape)
        && key.state == ButtonState::Pressed && !key.repeat && !key.synthetic)
}

fn window_list(profile: &Profile, key: &str) -> Vec<String> {
    profile
        .list(key)
        .unwrap_or_default()
        .iter()
        .filter_map(|value| match value {
            ProfileValue::Str(name) => Some(name.clone()),
            _ => None,
        })
        .collect()
}

fn visible(windows: &WindowManager, names: &[String]) -> bool {
    windows
        .visible()
        .any(|(_, window)| names.iter().any(|name| name == window.name()))
}

fn world_map_open(windows: &WindowManager) -> bool {
    windows
        .named_window("world_map")
        .and_then(|id| windows.window(id))
        .is_some_and(|window| window.accepts_input())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use cs_formats::layout::registry;
    use cs_profile::{MANIFEST_ID, MemorySource, engine};

    use super::*;

    #[test]
    fn hud_117_gm_level_survives_leaving_the_world_for_a_zone_change() {
        let source = MemorySource::new().with(
            MANIFEST_ID,
            "name = 'input-test'\nversion = '1.0.0'\nprofile_api = '3.0'",
        );
        let profile = Profile::load(
            &source,
            &engine::profile_schema().unwrap(),
            &engine::engine_tables().unwrap(),
        )
        .unwrap();
        let mut input = ClientInput::new(&profile, false);
        input.world.gm_level = 3;
        input.world.free_camera = true;
        input.leave_world();
        assert_eq!(input.world.gm_level, 3);
        assert!(!input.world.free_camera);
    }

    #[test]
    fn held_cursor_motion_replaces_sampled_motion_for_the_current_drag() {
        let source = MemorySource::new().with(
            MANIFEST_ID,
            "name = 'input-test'\nversion = '1.0.0'\nprofile_api = '3.0'",
        );
        let profile = Profile::load(
            &source,
            &engine::profile_schema().unwrap(),
            &engine::engine_tables().unwrap(),
        )
        .unwrap();
        let mut input = ClientInput::new(&profile, false);
        input.settings.mouse_scale = 2.0;
        input.settings.invert_pitch = true;
        let anchor = CursorPosition { x: 7.0, y: 8.0 };
        input.collect_motion(&[InputEvent::MouseButton {
            button: MouseButton::Right,
            state: ButtonState::Pressed,
            position: anchor,
            synthetic: false,
        }]);
        input.frame.mouse.right.held = true;
        input.frame.mouse.drag_delta = [1.0, 3.0];
        input.update_cursor_hold(true);
        assert_eq!(input.cursor_hold(), Some(anchor));

        // Raw drag motion reads the held cursor's movement in a frame without raw motion (PLAT-022).
        assert_eq!(input.settings.drag_motion, DragMotion::Raw);
        input.apply_held_cursor_motion([5.0, 4.0]);
        assert_eq!(input.frame.mouse.drag_delta, [10.0, -8.0]);

        input.settings.drag_motion = DragMotion::Cursor;
        input.apply_held_cursor_motion([5.0, 4.0]);
        assert_eq!(input.frame.mouse.drag_delta, [10.0, -8.0]);
        input.apply_held_cursor_motion([0.0, 0.0]);
        assert_eq!(input.frame.mouse.drag_delta, [0.0, 0.0]);

        input.frame.mouse.right.press = true;
        input.apply_held_cursor_motion([5.0, 4.0]);
        assert_eq!(input.frame.mouse.drag_delta, [0.0, 0.0]);
    }

    fn drag_input() -> ClientInput {
        let source = MemorySource::new().with(
            MANIFEST_ID,
            "name = 'drag-test'\nversion = '1.0.0'\nprofile_api = '3.0'",
        );
        let profile = Profile::load(
            &source,
            &engine::profile_schema().unwrap(),
            &engine::engine_tables().unwrap(),
        )
        .unwrap();
        let input = ClientInput::new(&profile, false);
        assert_eq!(input.settings.drag_motion, DragMotion::Raw);
        input
    }

    const PRESS: CursorPosition = CursorPosition { x: 300.0, y: 200.0 };

    fn at(x: f64, y: f64) -> InputEvent {
        InputEvent::CursorMoved(CursorPosition { x, y })
    }

    fn raw(dx: f64, dy: f64) -> InputEvent {
        InputEvent::RawMotion { dx, dy }
    }

    /// One world frame of a right drag in the order the front runtime runs it: the frame's events, the sampled
    /// mouse, the cursor movement the platform measured during the hold (`None` while the cursor is free), then
    /// the hold. Returns the drag motion the camera reads.
    fn drag_frame(input: &mut ClientInput, events: &[InputEvent], held: Option<[f64; 2]>) -> [f64; 2] {
        input.collect_motion(events);
        let right = &mut input.frame.mouse.right;
        right.press = events.iter().any(|event| {
            matches!(
                event,
                InputEvent::MouseButton {
                    state: ButtonState::Pressed,
                    ..
                }
            )
        });
        right.held = true;
        input.frame.mouse.drag_delta = input.settings.scale_drag(input.drag_motion);
        if let Some(delta) = held {
            input.apply_held_cursor_motion(delta);
        }
        input.update_cursor_hold(true);
        input.frame.mouse.drag_delta
    }

    fn press(input: &mut ClientInput) {
        let event = InputEvent::MouseButton {
            button: MouseButton::Right,
            state: ButtonState::Pressed,
            position: PRESS,
            synthetic: false,
        };
        assert_eq!(drag_frame(input, &[event], None), [0.0; 2]);
        assert_eq!(input.cursor_hold(), None);
    }

    /// Issue: a right drag stopped turning once the cursor hold began. A frame with raw motion reads only the raw
    /// motion, before and during the hold, whatever the cursor did.
    #[test]
    fn plat_022_inp_111_right_drag_with_raw_motion_reads_raw_only() {
        let mut input = drag_input();
        press(&mut input);
        assert_eq!(
            drag_frame(&mut input, &[at(335.0, 189.0), raw(12.0, -7.0)], None),
            [12.0, -7.0]
        );
        assert_eq!(input.cursor_hold(), Some(PRESS));
        assert_eq!(
            drag_frame(&mut input, &[raw(3.0, 1.0)], Some([9.0, 9.0])),
            [3.0, 1.0]
        );
        // Raw motion that sums to nothing is still the frame's motion.
        assert_eq!(
            drag_frame(&mut input, &[raw(4.0, 0.0), raw(-4.0, 0.0)], Some([9.0, 9.0])),
            [0.0, 0.0]
        );
    }

    /// Issue: a touchpad sent no raw motion and nothing turned. Without raw motion the drag reads the cursor:
    /// its positions while it is free, then the movement the platform measured during the hold.
    #[test]
    fn plat_022_inp_111_right_drag_without_raw_motion_reads_cursor_motion() {
        let mut input = drag_input();
        input.settings.mouse_scale = 2.0;
        input.settings.invert_pitch = true;
        press(&mut input);
        assert_eq!(drag_frame(&mut input, &[at(305.0, 198.0)], None), [10.0, 4.0]);
        assert_eq!(input.cursor_hold(), Some(PRESS));
        // The platform reports the press position to the app as the hold begins, which moves nothing.
        for _ in 0..5 {
            assert_eq!(
                drag_frame(&mut input, &[at(300.0, 200.0)], Some([5.0, -4.0])),
                [10.0, 8.0]
            );
            assert_eq!(input.cursor_hold(), Some(PRESS));
        }
        assert_eq!(drag_frame(&mut input, &[], Some([0.0, 0.0])), [0.0, 0.0]);
    }

    /// No frame adds the cursor's movement to raw motion, and one frame's raw motion never decides the next.
    #[test]
    fn plat_022_inp_111_right_drag_frame_never_adds_cursor_to_raw() {
        let mut input = drag_input();
        press(&mut input);
        // Each frame's events, the held cursor's movement and the drag motion read.
        type Frame<'a> = (&'a [InputEvent], Option<[f64; 2]>, [f64; 2]);
        let frames: [Frame; 6] = [
            (&[at(306.0, 200.0), raw(6.0, 0.0)], None, [6.0, 0.0]),
            (&[raw(2.0, 1.0)], Some([7.0, 7.0]), [2.0, 1.0]),
            (&[], Some([4.0, -1.0]), [4.0, -1.0]),
            (&[raw(1.0, 1.0), raw(1.0, 2.0)], Some([3.0, 3.0]), [2.0, 3.0]),
            (&[], Some([-2.0, 5.0]), [-2.0, 5.0]),
            (&[at(320.0, 220.0), raw(-1.0, 0.0)], Some([6.0, 6.0]), [-1.0, 0.0]),
        ];
        for (index, (events, held, expected)) in frames.into_iter().enumerate() {
            assert_eq!(drag_frame(&mut input, events, held), expected, "frame {index}");
        }
    }

    /// Issue #64 (Q-2296): a drag by a device that reports positions reads the motion the platform measured from
    /// its positions, free or held and in both kinds, never the cursor's movement. In the press frame the device's
    /// first position only sets the start, though the cursor jumped to it.
    #[test]
    fn plat_022_q2296_right_drag_by_positions_reads_the_platforms_motion_not_the_cursor() {
        let right = |state| InputEvent::MouseButton {
            button: MouseButton::Right,
            state,
            position: PRESS,
            synthetic: false,
        };
        for kind in [DragMotion::Raw, DragMotion::Cursor] {
            let mut input = drag_input();
            input.settings.drag_motion = kind;
            let first = drag_frame(
                &mut input,
                &[right(ButtonState::Pressed), at(340.0, 170.0)],
                Some([0.0; 2]),
            );
            assert_eq!(first, [0.0; 2], "{kind:?}");
            assert_eq!(input.cursor_hold(), None);
            let free = drag_frame(&mut input, &[at(352.0, 160.0), raw(6.0, -2.0)], Some([6.0, -2.0]));
            assert_eq!(free, [6.0, -2.0], "{kind:?}");
            assert_eq!(input.cursor_hold(), Some(PRESS));
            assert_eq!(
                drag_frame(&mut input, &[raw(6.0, -2.0)], Some([6.0, -2.0])),
                [6.0, -2.0]
            );
            assert_eq!(drag_frame(&mut input, &[], Some([0.0; 2])), [0.0; 2], "{kind:?}");
        }

        // A release and a new press in one frame end the hold: the motion it measured is not read in that frame.
        let mut input = drag_input();
        press(&mut input);
        assert_eq!(drag_frame(&mut input, &[at(305.0, 198.0)], None), [5.0, -2.0]);
        assert_eq!(input.cursor_hold(), Some(PRESS));
        let again = [right(ButtonState::Released), right(ButtonState::Pressed)];
        assert_eq!(drag_frame(&mut input, &again, Some([5.0, 5.0])), [0.0; 2]);
    }

    #[test]
    fn t_inp_12_camera_wheel_keeps_only_axes_declined_by_ui() {
        let frame = UiFrame {
            camera_wheel: [-2.0, 4.0],
            ..Default::default()
        };
        let settings = InputSettings {
            wheel_scale: 0.5,
            ..Default::default()
        };
        for (declined, expected) in [
            ([-2.0, 4.0], [-1.0, 2.0]),
            ([0.0, 4.0], [0.0, 2.0]),
            ([-2.0, 0.0], [-1.0, 0.0]),
            ([0.0, 0.0], [0.0, 0.0]),
        ] {
            let mut mouse = WorldMouse::sample(&frame, [0.0; 2], settings, true);
            mouse.retain_camera_wheel(declined);
            assert_eq!(mouse.wheel, expected);
        }
    }

    /// HUD-118 (Q-2057): an action pressed without a key is routed with the next frame's key presses, once, behind
    /// its own gate: a guarded action waits for no text entry, an `always` one does not, a GM action needs the GM
    /// level, and nothing is routed out of the world.
    #[test]
    fn hud_118_a_keyless_press_routes_once_behind_its_gate() {
        use cs_ui::input::InputSampler;

        let source = MemorySource::new().with(
            MANIFEST_ID,
            "name = 'press-test'\nversion = '1.0.0'\nprofile_api = '3.0'",
        );
        let profile = Profile::load(
            &source,
            &engine::profile_schema().unwrap(),
            &engine::engine_tables().unwrap(),
        )
        .unwrap();
        let mut input = ClientInput::new(&profile, false);
        let windows =
            WindowManager::new(registry::read(b"").unwrap(), [800, 600], Default::default()).unwrap();
        let mut ui = UiRuntime::new(windows, InputSampler::new(Duration::from_millis(500), 5));
        let frame = |input: &mut ClientInput, ui: &mut UiRuntime, presses: &[&str], in_world: bool| {
            for press in presses {
                input.press((*press).to_owned());
            }
            input.finish_frame(ui, &UiFrame::default(), in_world, false);
            input.frame.actions.clone()
        };
        let both = ["auto_attack", "next_view"];
        assert_eq!(
            frame(&mut input, &mut ui, &both, true),
            both,
            "the world, no text entry"
        );
        assert!(frame(&mut input, &mut ui, &[], true).is_empty(), "one press only");
        assert!(
            frame(&mut input, &mut ui, &["gm_turbo"], true).is_empty(),
            "not a GM"
        );
        assert!(
            frame(&mut input, &mut ui, &both, false).is_empty(),
            "out of the world"
        );
        ui.chat_entry_focused = true;
        assert_eq!(
            frame(&mut input, &mut ui, &both, true),
            ["next_view"],
            "typing: only the action whose gate is always"
        );
    }

    #[test]
    fn map_close_restores_only_eligible_windows_hidden_by_hide_all() {
        let source = MemorySource::new().with(
            MANIFEST_ID,
            "name = 'window-test'\nversion = '1.0.0'\nprofile_api = '3.0'",
        );
        let profile = Profile::load(
            &source,
            &engine::profile_schema().unwrap(),
            &engine::engine_tables().unwrap(),
        )
        .unwrap();
        let mut input = ClientInput::new(&profile, false);
        let registry =
            registry::read(b"[world_map]\nstyles = ['hides_others']\n[minimap]\n[copy]\ntemplate = true")
                .unwrap();
        let mut windows = WindowManager::new(registry, [800, 600], Default::default()).unwrap();
        let map = windows.create("world_map", 0).unwrap();
        let minimap = windows.create("minimap", 0).unwrap();
        let active = windows.instantiate("copy", 0).unwrap();
        let dormant = windows.instantiate("copy", 0).unwrap();
        let closed = windows.instantiate("copy", 0).unwrap();
        for id in [minimap, active, dormant, closed] {
            assert!(windows.show_without_opening(id, true));
        }

        let previous = windows.visible().map(|(id, _)| id).collect();
        assert!(windows.show(map, true));
        input.hide_hud_for_map(&mut windows, map, previous);
        assert!(!input.world_escape(&mut windows));
        assert_eq!(windows.visible().map(|(id, _)| id).collect::<Vec<_>>(), [map]);

        windows.set_restore_eligible(dormant, false);
        windows.hide(closed);
        windows.hide_without_refocus(map);
        input.restore_hud_after_map(&mut windows);
        assert!(!input.hud_hidden());
        assert_eq!(windows.visible().map(|(id, _)| id).collect::<Vec<_>>(), [active]);
        assert_eq!(windows.focused(), None);
    }
}
