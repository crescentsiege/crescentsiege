//! GPU-free UI system (UIS-001, ENG-014).

pub mod clone;
pub mod controls;
pub mod cursor;
pub mod draw;
pub mod input;
pub mod message_box;
pub mod placement;
pub mod text;
pub mod tree;
pub mod windows;

pub use cursor::CursorShape;
pub use input::ImePurpose;
pub use message_box::BoxAnswer;
pub use tree::NodeId;

/// An event raised by a control or message box (UIS-030 to UIS-040, UIS-051).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiEvent {
    Down {
        node: NodeId,
    },
    Repeat {
        node: NodeId,
    },
    DoubleClick {
        node: NodeId,
    },
    RightClick {
        node: NodeId,
    },
    RowDoubleClick {
        node: NodeId,
        row: usize,
    },
    TreeSelected {
        node: NodeId,
        selected: NodeId,
    },
    TreeExpanded {
        node: NodeId,
        expanded: bool,
    },
    /// Change the UI's shared hold on an image asset (LAY-002).
    TextureHold {
        asset: String,
        held: bool,
    },
    Click {
        node: NodeId,
    },
    Toggled {
        node: NodeId,
        checked: bool,
    },
    TextChanged {
        node: NodeId,
    },
    Submit {
        node: NodeId,
    },
    SelectionChanged {
        node: NodeId,
        selected: Option<usize>,
    },
    ValueChanged {
        node: NodeId,
        value: i32,
    },
    BoxAnswered {
        role: String,
        answer: BoxAnswer,
        text: Option<String>,
    },
    PlaySound {
        asset: String,
    },
    PlayUiOneShot {
        asset: String,
        sound: u32,
        max_instances: u8,
    },
}

/// Host services used by the UI (UIS-034, UIS-061, UIS-070, ENG-014).
pub trait UiPlatform {
    fn set_ime_allowed(&mut self, allowed: bool);
    /// Whether this window currently receives keyboard input.
    fn window_focused(&self) -> bool {
        true
    }
    /// Requests platform attention for an unfocused client window.
    fn request_attention(&mut self) {}
    /// Whether the OS displays the composition in its own window (PLAT-021).
    fn has_system_composition_window(&self) -> bool {
        false
    }
    fn set_ime_purpose(&mut self, purpose: ImePurpose);
    /// Positions the system composition window using an area in physical window pixels.
    fn set_ime_cursor_area(&mut self, rect: cs_formats::layout::Rect);
    fn clipboard_text(&mut self) -> Option<String>;
    fn set_clipboard_text(&mut self, text: &str);
    fn set_cursor_shape(&mut self, shape: CursorShape);
    /// Shows a custom cursor the host registered at profile load.
    fn set_custom_cursor(&mut self, _id: usize, fallback: CursorShape) {
        self.set_cursor_shape(fallback);
    }
}

use std::{ops::Range, time::Duration};

use cursor::UiCursor;
use draw::UiDrawList;
use input::{InputEvent, InputSampler, KeyboardEvent, UiInput};
use placement::UiScale;
use tree::UiTree;
use windows::{WindowId, WindowManager};

/// Hooks for control behaviour, text entry and presentation. The core determines the target,
/// traversal order and lifetime of the tree passed to these methods.
pub trait UiBehaviour {
    fn begin_frame(&mut self, _input: &UiInput, _dt: f64) {}

    /// Synchronises platform services with the UI tree that receives keyboard events.
    fn sync_platform(&mut self, _tree: Option<&mut UiTree>, _platform: &mut dyn UiPlatform) {}

    fn finish_frame(
        &mut self,
        _windows: &WindowManager,
        _messages: &message_box::MessageBoxes,
        _events: &mut Vec<UiEvent>,
    ) {
    }

    fn pointer_capture(&self) -> Option<NodeId> {
        None
    }

    fn cancel_pointer_capture(&mut self, _tree: &mut UiTree, _id: NodeId) {}

    fn tooltip_text(
        &mut self,
        tree: &UiTree,
        id: NodeId,
        point: input::CursorPosition,
    ) -> Option<cs_formats::layout::TextValue> {
        let node = tree.node(id)?;
        node.hit_test(point).then(|| node.tooltip.clone()).flatten()
    }

    fn begin_draw(&mut self) {}

    fn mouse(
        &mut self,
        _tree: &mut UiTree,
        _node: NodeId,
        _input: &UiInput,
        _events: &mut Vec<UiEvent>,
    ) -> bool {
        false
    }

    /// UIS-030 (Q-2502): this frame's step in seconds and `ui.repeat_delay`, for a push button driven outside
    /// [`Self::mouse`] (a message box's answer buttons): back inside while held, it presses again once its held time
    /// reaches the delay. The default never presses again.
    fn button_timing(&self) -> (f64, f64) {
        (0.0, f64::INFINITY)
    }

    /// Gives the host a chance to handle Escape after message boxes and before ordinary windows
    /// (INP-025). Return true to consume the event.
    fn key_before_window(&mut self, _event: &KeyboardEvent, _events: &mut Vec<UiEvent>) -> bool {
        false
    }

    fn key(
        &mut self,
        _tree: &mut UiTree,
        _event: &KeyboardEvent,
        _platform: &mut dyn UiPlatform,
        _events: &mut Vec<UiEvent>,
    ) -> bool {
        false
    }

    fn wheel(&mut self, _tree: &mut UiTree, _wheel: [f32; 2], _events: &mut Vec<UiEvent>) {}

    fn tick(&mut self, _tree: &mut UiTree, _dt: f64, _events: &mut Vec<UiEvent>) {}

    fn draw_tree(&mut self, _tree: &UiTree, _list: &mut UiDrawList) {}

    /// The draw list's quads `quads` are what painting window `window` of the stack added, its own output: a host
    /// that needs each window's pixels (a capture's per-window regions) records them here.
    fn window_drawn(&mut self, _window: WindowId, _quads: Range<usize>) {}

    fn draw_overlay(&mut self, _overlay: UiOverlay, _windows: &WindowManager, _list: &mut UiDrawList) {}
}

impl UiBehaviour for () {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiOverlay {
    DraggedItem,
    WorldTooltips,
    ScreenTooltip,
}

#[derive(Debug, Clone, Copy)]
pub struct UiFrameTime {
    pub now: Duration,
    pub elapsed: Duration,
}

#[derive(Debug, Default)]
pub struct UiFrame {
    pub events: Vec<UiEvent>,
    /// Events that reached the binding layer, in stream order (UIS-050).
    pub unhandled_keyboard: Vec<KeyboardEvent>,
    /// How each event in the sampled keyboard stream was routed.
    pub key_routes: Vec<KeyRoute>,
    /// The sampled frame, including input the UI handled (INP-022, INP-023).
    pub input: UiInput,
    pub mouse_used: bool,
    /// The wheel delta available to the world camera.
    pub camera_wheel: [f32; 2],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyRoute {
    Ui,
    Host,
    Suppressed,
    Unhandled,
}

#[derive(Debug, Clone, Copy)]
pub enum KeyStage {
    BeforeWindow,
    FocusedWindow,
    AfterWindow,
}

/// Runs the GPU-independent portion of F5 and emits the UI portion of F9 (ENG-010).
#[derive(Debug)]
pub struct UiRuntime {
    pub windows: WindowManager,
    pub messages: message_box::MessageBoxes,
    pub cursor: UiCursor,
    pub input: InputSampler,
    pub chat_entry_focused: bool,
    /// Whether message boxes take keyboard input this frame.
    pub box_keys_enabled: bool,
    /// Hide-all suppresses box drawing while boxes continue to receive input.
    pub boxes_hidden: bool,
    /// UIS-050A (Q-2532): the window entry that had the text focus when [Self::settle_entry_focus] last ran, so an
    /// entry newly focused since (a click into it) takes the focus from a box's entry.
    window_entry: Option<(WindowId, NodeId)>,
}

impl UiRuntime {
    #[must_use]
    pub fn new(windows: WindowManager, input: InputSampler) -> Self {
        let mut cursor = UiCursor::default();
        cursor.rescale(windows.scale());
        Self {
            windows,
            messages: message_box::MessageBoxes::default(),
            cursor,
            input,
            chat_entry_focused: false,
            box_keys_enabled: true,
            boxes_hidden: false,
            window_entry: None,
        }
    }

    /// UIS-050, UIS-050A (Q-2529): a message box whose entry took the text focus (posted or given a prompt with it
    /// focused, or clicked) takes it from every other focused entry, a chat or command entry included, so keys go to
    /// the box. When the box closes no entry has the focus until one is clicked or opened. While boxes take no keys
    /// ([Self::box_keys_enabled]) a box's entry takes nothing. UIS-050A (Q-2532): one entry has the keyboard, so a
    /// window's entry newly focused since the last call (a click into it) takes the focus from the boxes' entries in
    /// turn. The frame runs this at its start and end; a host that reads [Self::typing_chat_or_command] before the
    /// frame calls it first.
    pub fn settle_entry_focus(&mut self) {
        if self.messages.take_entry_focus() && self.box_keys_enabled {
            self.windows.yield_entries();
            self.chat_entry_focused = false;
        }
        let window_entry = self.window_entry();
        if window_entry.is_some() && window_entry != self.window_entry {
            self.messages.yield_entries();
        }
        self.window_entry = window_entry;
    }

    /// The window entry with the text focus: the keyboard target's focused entry, a chat or command entry included.
    fn window_entry(&self) -> Option<(WindowId, NodeId)> {
        let id = self.windows.keyboard_target()?;
        Some((id, self.windows.window(id)?.tree.focused_entry()?))
    }

    /// UIS-050A (Q-2532): whether an entry has the text focus, so no character key reaches the game's key bindings:
    /// a chat or command entry, another window's entry (box or no box), or the focused box's entry while boxes take
    /// keys.
    #[must_use]
    pub fn entry_has_text_focus(&self) -> bool {
        self.typing_chat_or_command()
            || self.window_entry().is_some()
            || self.box_keys_enabled
                && self
                    .messages
                    .focused()
                    .is_some_and(|message| message.tree.focused_entry().is_some())
    }

    pub fn resize(&mut self, viewport: [u32; 2], scale: UiScale) {
        self.windows.resize(viewport, scale);
        self.messages.reflow(&self.windows);
        self.cursor.rescale(scale);
    }

    /// Samples buffered platform events and runs UIS-001 steps 1 to 5.
    pub fn frame(
        &mut self,
        time: UiFrameTime,
        events: impl IntoIterator<Item = InputEvent>,
        platform: &mut dyn UiPlatform,
        behaviour: &mut impl UiBehaviour,
    ) -> UiFrame {
        let input = self.input.sample(time.now, events);
        self.frame_sampled(input, time.elapsed, platform, behaviour)
    }

    /// Runs the same frame path with an already sampled input for replay and headless callers.
    pub fn frame_sampled(
        &mut self,
        input: UiInput,
        elapsed: Duration,
        platform: &mut dyn UiPlatform,
        behaviour: &mut impl UiBehaviour,
    ) -> UiFrame {
        self.frame_sampled_with_key_hook(input, elapsed, platform, behaviour, |_, _, _| false)
    }

    /// Lets the host apply its Escape rules before the focused window and its default window
    /// handling after the window's controls decline the key.
    pub fn frame_sampled_with_key_hook(
        &mut self,
        input: UiInput,
        elapsed: Duration,
        platform: &mut dyn UiPlatform,
        behaviour: &mut impl UiBehaviour,
        mut key_hook: impl FnMut(&KeyboardEvent, &mut WindowManager, KeyStage) -> bool,
    ) -> UiFrame {
        let mut frame = UiFrame {
            events: self.windows.drain_events().collect(),
            input,
            ..UiFrame::default()
        };
        let dt = elapsed.as_secs_f64();
        behaviour.begin_frame(&frame.input, dt);
        self.cursor.update(frame.input.cursor, platform);
        self.settle_entry_focus();
        self.sync_platform(platform, behaviour);
        let box_only = !self.typing_chat_or_command() && self.messages.focused().is_some();
        // UIS-050A (Q-2532): under a box, a window entry with the text focus still gets the characters and the
        // editing keys; Enter, Escape and the other keys go where UIS-050 sends them.
        let entry_under_box = box_only && self.window_entry().is_some();
        for event in &frame.input.keyboard {
            let escape = event.is_escape_press();
            let typed = entry_under_box && event.types_into_entry();
            let used_by_box = !typed
                && self.box_keys_enabled
                && (box_only || escape)
                && self.messages.key(event, platform, behaviour, &mut frame.events);
            let route = if typed {
                if self.windows.key(event, platform, behaviour, &mut frame.events) {
                    KeyRoute::Ui
                } else {
                    frame.unhandled_keyboard.push(event.clone());
                    KeyRoute::Unhandled
                }
            } else if used_by_box {
                KeyRoute::Ui
            } else if key_hook(event, &mut self.windows, KeyStage::BeforeWindow) {
                self.sync_platform(platform, behaviour);
                KeyRoute::Host
            } else if box_only {
                frame.unhandled_keyboard.push(event.clone());
                KeyRoute::Unhandled
            } else if escape && self.windows.stop_escape() {
                KeyRoute::Suppressed
            } else if key_hook(event, &mut self.windows, KeyStage::FocusedWindow)
                || (escape && behaviour.key_before_window(event, &mut frame.events))
            {
                self.sync_platform(platform, behaviour);
                KeyRoute::Host
            } else if self.windows.key(event, platform, behaviour, &mut frame.events)
                || key_hook(event, &mut self.windows, KeyStage::AfterWindow)
            {
                KeyRoute::Ui
            } else {
                frame.unhandled_keyboard.push(event.clone());
                KeyRoute::Unhandled
            };
            frame.key_routes.push(route);
        }
        let pointer = frame.input.pointer_only();
        let previous = self.windows.sample_cursor(pointer.cursor);
        // IWN-088 (Q-2021): a window's own box sits on its window, wherever the host moved it since the last frame.
        self.messages.follow(&self.windows);
        frame.mouse_used = self.messages.mouse(&pointer, behaviour, &mut frame.events);
        if frame.mouse_used {
            self.windows.block_pointer(&pointer);
        } else {
            frame.mouse_used = self
                .windows
                .mouse(&pointer, &previous, behaviour, &mut frame.events);
        }
        let wheel = frame.input.wheel;
        if wheel != [0.0; 2]
            && !self.messages.wheel(wheel, behaviour, &mut frame.events)
            && !self.windows.wheel(wheel, behaviour, &mut frame.events)
        {
            frame.camera_wheel = wheel;
        }
        self.windows.tick(dt, behaviour, &mut frame.events);
        self.messages.follow(&self.windows);
        self.messages.tick(dt, behaviour, &mut frame.events);
        self.settle_entry_focus();
        self.sync_platform(platform, behaviour);
        behaviour.finish_frame(&self.windows, &self.messages, &mut frame.events);
        frame
    }

    pub fn typing_chat_or_command(&self) -> bool {
        self.chat_entry_focused || self.windows.priority_entry_window().is_some()
    }

    fn sync_platform(&mut self, platform: &mut dyn UiPlatform, behaviour: &mut impl UiBehaviour) {
        // UIS-050A (Q-2532): a window entry with the text focus keeps the caret and the input method under a box.
        let typing = self.typing_chat_or_command() || self.window_entry().is_some();
        let tree = if !typing && self.messages.focused().is_some() {
            self.box_keys_enabled
                .then(|| self.messages.focused_mut())
                .flatten()
                .map(|message| &mut message.tree)
        } else {
            self.windows
                .keyboard_target()
                .and_then(|id| self.windows.window_mut(id))
                .map(|window| &mut window.tree)
        };
        behaviour.sync_platform(tree, platform);
    }

    /// Appends screen-space commands after the world has been drawn, in UIS-001 step 7 order.
    pub fn draw(&self, behaviour: &mut impl UiBehaviour, list: &mut UiDrawList) {
        self.draw_with(behaviour, list, |behaviour, tree, list| {
            if let Some(tree) = tree {
                behaviour.draw_tree(tree, list);
            }
        });
    }

    /// Paint host content below the windows, then paint each window in stacking order.
    pub fn draw_with<B: UiBehaviour>(
        &self,
        behaviour: &mut B,
        list: &mut UiDrawList,
        mut paint: impl FnMut(&mut B, Option<&UiTree>, &mut UiDrawList),
    ) {
        self.draw_with_overlay(behaviour, list, &mut paint, |_, _| {});
    }

    /// Paint a host overlay above the windows, before message boxes and the cursor.
    pub fn draw_with_overlay<B: UiBehaviour>(
        &self,
        behaviour: &mut B,
        list: &mut UiDrawList,
        mut paint: impl FnMut(&mut B, Option<&UiTree>, &mut UiDrawList),
        overlay: impl FnOnce(&mut B, &mut UiDrawList),
    ) {
        behaviour.begin_draw();
        paint(behaviour, None, list);
        for (id, window) in self.windows.visible().rev() {
            let start = list.quads.len();
            paint(behaviour, Some(&window.tree), list);
            behaviour.window_drawn(id, start..list.quads.len());
        }
        overlay(behaviour, list);
        for overlay in [
            UiOverlay::DraggedItem,
            UiOverlay::WorldTooltips,
            UiOverlay::ScreenTooltip,
        ] {
            behaviour.draw_overlay(overlay, &self.windows, list);
        }
        self.draw_messages_and_cursor(behaviour, list);
    }

    /// Paints a display-only screen, optionally with one window beneath its message boxes and cursor.
    pub fn draw_single_window(
        &self,
        window: Option<WindowId>,
        behaviour: &mut impl UiBehaviour,
        list: &mut UiDrawList,
    ) {
        behaviour.begin_draw();
        if let Some((id, window)) = window
            .and_then(|id| Some((id, self.windows.window(id)?)))
            .filter(|(_, window)| window.visible())
        {
            let start = list.quads.len();
            behaviour.draw_tree(&window.tree, list);
            behaviour.window_drawn(id, start..list.quads.len());
        }
        self.draw_messages_and_cursor(behaviour, list);
    }

    fn draw_messages_and_cursor(&self, behaviour: &mut impl UiBehaviour, list: &mut UiDrawList) {
        if !self.boxes_hidden {
            for message in self.messages.visible() {
                behaviour.draw_tree(&message.tree, list);
            }
        }
        self.cursor.draw(list);
    }
}
