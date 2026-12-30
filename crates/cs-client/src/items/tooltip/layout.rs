//! Layout sizing and placement for item and repair tooltips.

use cs_formats::layout::{Font, HorizontalAlign, NodeKind};
use cs_profile::engine::items_ui::{Align, Settings, TooltipStyle};
use cs_ui::{
    NodeId, controls::image, input::CursorPosition, placement::UiScale, text::TextMetrics,
    windows::WindowManager,
};

use super::{LINE_COUNT, Line};
use crate::items::{Windows, status::Presentation};

pub(super) const INFO: &str = "item_info";
pub(super) const REPAIR: &str = "repair_tip";

const REPAIR_IDS: [&str; 4] = [
    "string_title",
    "string_dur_max",
    "string_dur_current",
    "string_repairgold",
];

#[derive(Debug, Default)]
pub(super) struct Layout {
    metrics: Vec<Measured>,
    scale: Option<UiScale>,
}

#[derive(Debug)]
struct Measured {
    text: String,
    title: Font,
    font: Font,
    width: i32,
    height: i32,
}

impl Layout {
    pub fn paint(
        &mut self,
        windows: &Windows,
        ui: &mut WindowManager,
        metrics: &mut impl TextMetrics,
        presentation: Presentation<'_>,
        point: CursorPosition,
        lines: Vec<Line>,
    ) {
        let Presentation { settings, rows, .. } = presentation;
        let Some(id) = windows.id(INFO) else { return };
        let Some(bg) = windows.control(ui, INFO, "mins") else {
            return;
        };
        let scale = ui.scale();
        if self.scale.replace(scale) != Some(scale) {
            self.metrics.clear();
        }
        let Some(window) = ui.window(id) else { return };
        let tree = &window.tree;
        let mut controls = line_nodes(windows, ui);
        let mut width = 0;
        let mut last_bottom = 0i32;
        let mut placed = Vec::with_capacity(lines.len());
        let mut lines = lines.into_iter();
        for (index, control) in controls.iter_mut().enumerate() {
            let Some((node, line)) = (*control).zip(lines.next()) else {
                break;
            };
            let Some(rect) = tree.layout_rect(node) else {
                break;
            };
            let Some(NodeKind::Text(text)) = tree.node(node).map(|node| &node.kind) else {
                break;
            };
            let title = styled_font(&text.font, rows.tooltip_styles.get("title"), true);
            let font = styled_font(
                &text.font,
                rows.tooltip_styles.get(&line.style),
                line.style == "title",
            );
            let measured = match self.metrics.get(index) {
                Some(measured)
                    if measured.text == line.text && measured.font == font && measured.title == title =>
                {
                    measured
                }
                _ => {
                    let measured = Measured {
                        width: metrics
                            .measure(&title, scale.factor() as f32, &line.text)
                            .width
                            .ceil() as i32,
                        height: metrics
                            .measure(&font, scale.factor() as f32, "")
                            .line_height
                            .ceil() as i32,
                        text: line.text.clone(),
                        font: font.clone(),
                        title,
                    };
                    if let Some(old) = self.metrics.get_mut(index) {
                        *old = measured;
                    } else {
                        self.metrics.push(measured);
                    }
                    let Some(measured) = self.metrics.get(index) else {
                        continue;
                    };
                    measured
                }
            };
            width = width.max(measured.width);
            let [left, top, _, bottom] = rect;
            let (top, bottom) = if settings.tooltip_fixed_lines {
                (top, bottom)
            } else {
                let top = if index == 0 {
                    top
                } else {
                    last_bottom.saturating_add(scale.pixels(2))
                };
                (top, top.saturating_add(measured.height))
            };
            last_bottom = bottom;
            placed.push((node, left, top, bottom, font, line));
            *control = None;
        }
        if placed.is_empty() {
            ui.hide_immediately(id);
            return;
        }
        let width = width
            .saturating_add(scale.pixels(settings.tooltip_pad_width))
            .max(0);
        let height = last_bottom
            .saturating_add(scale.pixels(settings.tooltip_pad_bottom))
            .max(0);
        let origin = item_position(
            point,
            [width, height],
            ui.viewport(),
            scale.pixels(settings.tooltip_offset_x),
        );
        let [x, y] = origin;
        let right = x.saturating_add(width);
        let rect = [x, y, right, y.saturating_add(height)];
        ui.show_passive(id);
        ui.move_to(id, origin);
        ui.set_region(id, rect);
        let Some(window) = ui.window_mut(id) else { return };
        let tree = &mut window.tree;
        image::set_rect(tree, bg, rect);
        if let Some(bg) = tree.node_mut(bg) {
            bg.rect = rect;
            bg.hidden = false;
        }
        for (id, left, top, bottom, font, line) in placed {
            let Some(node) = tree.node_mut(id) else { continue };
            let NodeKind::Text(text) = &mut node.kind else {
                continue;
            };
            text.font = font;
            text.colour = line.colour;
            text.single_line = true;
            text.align = match line.align {
                Align::Centre => HorizontalAlign::Centre,
                Align::Left => HorizontalAlign::Left,
                Align::Right => HorizontalAlign::Right,
            };
            node.rect = [
                x.saturating_add(left),
                y.saturating_add(top),
                right.saturating_sub(scale.pixels(8)),
                y.saturating_add(bottom),
            ];
            node.text = Some(match line.align {
                Align::Centre | Align::Right => line.text,
                Align::Left => format!("  {}", line.text),
            });
            node.hidden = false;
        }
        for id in controls.into_iter().flatten() {
            if let Some(node) = tree.node_mut(id) {
                node.text = Some(String::new());
                node.hidden = true;
            }
        }
    }
}

fn styled_font(font: &Font, style: Option<&TooltipStyle>, title: bool) -> Font {
    let (size, bold) = style.map_or_else(|| (if title { 13.0 } else { 11.0 }, title), |s| (s.size, s.bold));
    Font {
        size,
        bold,
        ..font.clone()
    }
}

fn line_nodes(windows: &Windows, ui: &WindowManager) -> [Option<NodeId>; LINE_COUNT] {
    const IDS: [&str; LINE_COUNT] = [
        "string_0",
        "string_1",
        "string_2",
        "string_3",
        "string_4",
        "string_5",
        "string_6",
        "string_7",
        "string_8",
        "string_9",
        "string_10",
        "string_11",
        "string_12",
        "string_13",
        "string_14",
        "string_15",
        "string_16",
        "string_17",
        "string_18",
        "string_19",
        "string_20",
        "string_21",
        "string_22",
        "string_23",
        "string_24",
        "string_25",
        "string_26",
        "string_27",
        "string_28",
        "string_29",
        "string_30",
        "string_31",
        "string_32",
        "string_33",
        "string_34",
        "string_35",
        "string_36",
        "string_37",
        "string_38",
        "string_39",
    ];
    IDS.map(|id| windows.control(ui, INFO, id))
}

fn pointer(point: CursorPosition) -> [i32; 2] {
    [point.x as i32, point.y as i32]
}

pub(super) fn item_position(
    point: CursorPosition,
    [w, h]: [i32; 2],
    viewport: [u32; 2],
    offset: i32,
) -> [i32; 2] {
    let [x, y] = pointer(point).map(|coordinate| coordinate.saturating_add(2));
    let [vw, vh] = viewport.map(|n| i32::try_from(n).unwrap_or(i32::MAX));
    let left = if x.saturating_add(w) < vw {
        x.saturating_add(offset)
    } else {
        x.saturating_sub(w)
    };
    let above = y.saturating_sub(h);
    let top = if above > 0 {
        above
    } else if y.saturating_add(h) < vh {
        y
    } else {
        vh.saturating_sub(h)
    };
    [left, top]
}

pub(super) fn repair(
    windows: &Windows,
    ui: &mut WindowManager,
    settings: &Settings,
    point: CursorPosition,
    lines: [Option<String>; 4],
    price_colour: u32,
) {
    let Some(id) = windows.id(REPAIR) else { return };
    let nodes = REPAIR_IDS.map(|control| windows.control(ui, REPAIR, control));
    if nodes.first().is_none_or(Option::is_none) {
        return;
    }
    let Some(rect) = ui
        .window(id)
        .and_then(|window| window.tree.layout_rect(window.tree.root()?))
    else {
        return;
    };
    let [l, t, r, b] = rect;
    let [w, h] = [r.saturating_sub(l), b.saturating_sub(t)];
    let [x, y] = pointer(point);
    let scale = ui.scale();
    let edge = if settings.repair_right_edge == 0 {
        i32::try_from(ui.viewport()[0]).unwrap_or(i32::MAX)
    } else {
        scale.pixels(i32::try_from(settings.repair_right_edge).unwrap_or(i32::MAX))
    };
    let right = x.saturating_add(scale.pixels(26));
    let left = if right.saturating_add(w) > edge {
        x.saturating_sub(w)
    } else {
        right
    };
    let above = y.saturating_sub(h);
    ui.show_passive(id);
    ui.move_to(id, [left, if above < 0 { y } else { above }]);
    let Some(window) = ui.window_mut(id) else { return };
    for (index, (node, line)) in nodes.into_iter().zip(lines).enumerate() {
        let Some(node) = node.and_then(|id| window.tree.node_mut(id)) else {
            continue;
        };
        node.hidden = line.is_none();
        node.text = Some(line.unwrap_or_default());
        if index == 3
            && let NodeKind::Text(text) = &mut node.kind
        {
            text.colour = price_colour;
        }
    }
}
