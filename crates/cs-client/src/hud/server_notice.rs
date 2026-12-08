//! HUD-141 server notices and HLP-050 to HLP-053 replacement and scrolling.

use cs_formats::layout::{NodeKind, VerticalAlign};
use cs_profile::engine::hud::{self, HudString, WindowRole};
use cs_ui::{
    UiEvent, UiFrame,
    controls::ControlState,
    input::{ButtonState, KeyboardEvent, LogicalKey, NamedKey},
    text::TextMetrics,
    windows::WindowManager,
};

use super::{
    Hud, Text, hp_bar,
    windows::{Lookup, range_slider, set_text},
};

const ROLE: WindowRole = WindowRole::Notice;

#[derive(Debug, Default)]
pub(super) struct ServerNotice {
    lines: String,
    first: usize,
    pending: Option<Vec<String>>,
}

impl Hud {
    pub(super) fn server_notice(&mut self, ui: &mut WindowManager, text: Text<'_>, lines: &[String]) {
        let Some(id) = self.windows.id(ROLE) else {
            if text.profile.front_data().windows.contains_key(ROLE.name()) {
                self.server_notice.pending = Some(lines.to_vec());
            }
            return;
        };
        self.server_notice.pending = None;
        let split = lines.iter().position(|line| line.contains('#'));
        let mut main = lines.to_vec();
        let event = split.map_or_else(Vec::new, |split| {
            let mut event = main.split_off(split);
            if let Some(first) = event.first_mut() {
                *first = first.replacen('#', " ", 1);
            }
            event
        });
        self.server_notice.lines = main.join("\n").replace('|', "\n");
        self.server_notice.first = 0;
        let tips = hud::notice_tips(text.profile);
        let tip = if !lines.is_empty() && event.is_empty() && !tips.is_empty() {
            tips.get(self.random.integer(tips.len() as u32) as usize)
                .and_then(|id| text.optional_format(id, &[]))
                .unwrap_or_default()
        } else {
            String::new()
        };
        if let Some(tree) = self.windows.tree_mut(ui, ROLE) {
            let lookup = Lookup::new(text.profile, ROLE, tree, None);
            for (key, value, hidden) in [
                ("txt_notice", String::new(), false),
                ("txt_event", event.join("\n").replace('|', "\n"), event.is_empty()),
                ("txt_tip", tip, !event.is_empty()),
            ] {
                let node = lookup.find(tree, key);
                set_text(tree, node, value);
                if let Some(node) = node {
                    tree.set_hidden(node, hidden);
                }
            }
            if let Some(node) = lookup
                .find(tree, "txt_event_heading")
                .and_then(|node| tree.node_mut(node))
            {
                node.text = if !event.is_empty() {
                    None
                } else if lines.is_empty() {
                    Some(String::new())
                } else {
                    Some(text.hud(HudString::NoticeTipHeading, &[]))
                };
            }
            if let Some(ControlState::Slider(slider)) = lookup
                .find(tree, "scroll")
                .and_then(|id| range_slider(tree, id))
                .and_then(|id| tree.node_mut(id))
                .map(|node| &mut node.control)
            {
                slider.set(0, 0, 0);
            }
        }
        if lines.is_empty() {
            ui.hide_immediately(id);
        } else if self.windows.has_layout(ui, ROLE) {
            if ui.window(id).is_some_and(|window| window.visible()) {
                ui.hide_immediately(id);
            }
            if let Some([left, _, right, _]) = ui.window(id).map(|window| window.rect()) {
                let x = (ui.viewport()[0] as i32).saturating_sub(right.saturating_sub(left));
                ui.move_to(id, [x, hp_bar::scaled(ui, self.settings.notice_y)]);
            }
            ui.show(id, false);
            ui.focus(id);
        }
    }

    pub(crate) fn server_notice_frame(
        &mut self,
        ui: &mut WindowManager,
        text: Text<'_>,
        metrics: &mut impl TextMetrics,
        frame: Option<&mut UiFrame>,
    ) {
        let Some(id) = self.windows.id(ROLE) else { return };
        if let Some(lines) = self.server_notice.pending.take() {
            self.server_notice(ui, text, &lines);
        }
        if !ui.window(id).is_some_and(|window| window.accepts_input()) {
            return;
        }
        let focused = ui.focused() == Some(id);
        let at_rest = ui.window(id).is_some_and(|window| window.allows_hover());
        let Some(tree) = self.windows.tree_mut(ui, ROLE) else {
            return;
        };
        let lookup = Lookup::new(text.profile, ROLE, tree, None);
        let scroll = lookup.find(tree, "scroll");
        let close = lookup.find(tree, "btn_close");
        let slider = scroll.and_then(|id| range_slider(tree, id));
        if let Some(scroll) = scroll {
            tree.set_hidden(scroll, false);
        }
        if let Some(frame) = frame {
            let key = |name| {
                focused
                    && frame.unhandled_keyboard.iter().any(|event| {
                        matches!(event, KeyboardEvent::Key(key) if key.state == ButtonState::Pressed
                    && key.logical == LogicalKey::Named(name))
                    })
            };
            let clicked = frame
                .events
                .iter()
                .any(|event| matches!(event, UiEvent::Click { node } if Some(*node) == close));
            if clicked || (at_rest && (key(NamedKey::Escape) || key(NamedKey::Enter))) {
                ui.hide(id);
                return;
            }
            if let Some(value) = frame.events.iter().find_map(|event| match event {
                UiEvent::ValueChanged { node, value } if Some(*node) == scroll || Some(*node) == slider => {
                    Some(*value)
                }
                _ => None,
            }) {
                self.server_notice.first = value.max(0) as usize;
            } else if focused {
                let keys = isize::from(key(NamedKey::ArrowDown)) - isize::from(key(NamedKey::ArrowUp));
                let wheel = frame.input.wheel[1];
                self.server_notice.first = self
                    .server_notice
                    .first
                    .saturating_add_signed(keys - wheel as isize);
                frame.camera_wheel = [0.0; 2];
            }
        }
        let Some(node) = lookup.find(tree, "txt_notice") else {
            return;
        };
        let Some(control) = tree.node(node) else { return };
        let NodeKind::Text(spec) = &control.kind else {
            return;
        };
        let [l, t, r, b] = control.rect;
        let scale = tree.scale().factor() as f32;
        let gap = text.profile.int("hud.notice.line_gap").unwrap_or(5) as i32;
        let advance = metrics
            .measure(&spec.font, scale, " ")
            .line_height
            .max(spec.font.size * scale)
            + gap as f32 * scale;
        let rows = crate::m10::service_help::visible_rows((b - t) as f32, advance, gap as f32 * scale);
        let wrapped = crate::m10::service_help::wrap(&self.server_notice.lines, |part| {
            let part = part.strip_prefix(' ').unwrap_or(part);
            metrics.measure(&spec.font, scale, part).width <= (r - l) as f32
        });
        let max = wrapped.len().saturating_sub(rows);
        self.server_notice.first = self.server_notice.first.min(max);
        let value = wrapped
            .into_iter()
            .map(|line| line.strip_prefix(' ').unwrap_or(line))
            .skip(self.server_notice.first)
            .take(rows)
            .collect::<Vec<_>>()
            .join("\n");
        set_text(tree, Some(node), value);
        if let Some(node) = tree.node_mut(node)
            && let NodeKind::Text(spec) = &mut node.kind
        {
            spec.single_line = false;
            spec.valign = VerticalAlign::Top;
            spec.line_spacing = gap;
        }
        if let Some(slider) = slider
            && let Some(ControlState::Slider(state)) = tree.node_mut(slider).map(|node| &mut node.control)
        {
            state.page = rows.min(i32::MAX as usize) as i32;
            state.set(
                0,
                max.min(i32::MAX as usize) as i32,
                self.server_notice.first as i32,
            );
        }
    }
}
