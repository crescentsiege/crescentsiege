//! Layout sizing and placement for item and repair tooltips.

use std::collections::HashMap;

use cs_formats::layout::{Font, HorizontalAlign, NodeKind, Rect};
use cs_profile::engine::items_ui::{
    Align, Rows, Settings, TooltipSections, TooltipStyle, TooltipWidth, layouts::Bindings,
};
use cs_ui::{
    NodeId,
    controls::{ControlState, image},
    input::CursorPosition,
    placement::UiScale,
    text::TextMetrics,
    tree::{RuntimeDraw, UiTree},
    windows::{WindowId, WindowManager},
};

use super::{Header, LINE_COUNT, Line, Sectioned};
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
    /// IWN-058: the measured widths of sectioned lines, by text and font, for this UI scale.
    widths: Vec<(String, Font, i32)>,
    /// IWN-058A (Q-2596): the second `item_info` box, for the worn item.
    compare: Option<WindowId>,
    /// IWN-058: a header text's colour in its layout, which a row without a colour leaves it.
    colours: HashMap<(WindowId, NodeId), u32>,
}

/// The widest any cache of measured widths grows before it starts again.
const WIDTHS: usize = 256;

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

/// IWN-058 (Q-2596): the controls `tooltip.sections` names, found in one `item_info` tree.
#[derive(Debug)]
struct Nodes {
    /// The header texts in [Header::FIELDS] order.
    header: [Option<NodeId>; 5],
    durability_bar: Option<NodeId>,
    icon: Option<NodeId>,
    lines: Vec<NodeId>,
    bars: Vec<NodeId>,
    backs: Vec<NodeId>,
}

impl Nodes {
    fn find(bindings: &Bindings, tree: &UiTree, sections: &TooltipSections) -> Self {
        let node = |path: &str| {
            let path = bindings.controls.get(path)?.first()?;
            path.iter().try_fold(tree.root()?, |parent, &child| {
                tree.node(parent)?.children().get(child).copied()
            })
        };
        let all = |paths: &[String]| -> Vec<NodeId> {
            paths.iter().filter_map(|path| node(path.as_str())).collect()
        };
        let header = &sections.header;
        Self {
            header: [
                &header.heading,
                &header.name,
                &header.grade,
                &header.kind,
                &header.durability,
            ]
            .map(|path| path.as_deref().and_then(node)),
            durability_bar: header.durability_bar.as_deref().and_then(node),
            icon: header.icon.as_deref().and_then(node),
            lines: all(&sections.lines),
            bars: all(&sections.bars),
            backs: all(&sections.backs),
        }
    }
}

/// One sectioned box's size and its controls' rectangles, relative to its top left corner.
#[derive(Debug)]
struct Plan {
    size: [i32; 2],
    lines: Vec<(NodeId, Rect, Font, Line)>,
    unused: Vec<NodeId>,
    /// Each listed bar with its rectangle, none where it is hidden.
    bars: Vec<(NodeId, Option<Rect>)>,
    backs: Vec<(NodeId, Rect)>,
    /// Each header text with its rectangle and its field.
    header: Vec<(NodeId, Rect, super::HeaderField)>,
    durability_bar: Option<(NodeId, Rect)>,
    /// IWN-058 (Q-2599): the pictures the durability bar is drawn with, moved with it.
    durability_pictures: Vec<(NodeId, Rect)>,
    /// IWN-058 (Q-2599): the images directly under the root that no list or header field names, W wide.
    fixed: Vec<(NodeId, Rect)>,
    icon: Option<NodeId>,
}

fn sized([left, top, _, bottom]: Rect, width: i32) -> Rect {
    [left, top, left.saturating_add(width), bottom]
}

impl Layout {
    /// Hides the item tooltip, its second box (IWN-058A) and the repair tooltip.
    pub fn hide(&self, windows: &Windows, ui: &mut WindowManager) {
        if let Some(id) = windows.id(REPAIR) {
            ui.hide_immediately(id);
        }
        self.hide_item_boxes(windows, ui);
    }

    /// Hides the item tooltip and its second box (IWN-058A).
    pub fn hide_item_boxes(&self, windows: &Windows, ui: &mut WindowManager) {
        if let Some(id) = windows.id(INFO) {
            ui.hide_immediately(id);
        }
        self.hide_compare(ui);
    }

    fn hide_compare(&self, ui: &mut WindowManager) {
        if let Some(id) = self.compare {
            ui.hide_immediately(id);
        }
    }

    /// IWN-058 and IWN-058A (Q-2596): draws `main` in `item_info` and, with `compare`, the worn item's box in a second
    /// copy of its layout. The main box's bottom right corner is at the cursor, an edge that would leave the viewport
    /// at the left or the top at 0. The second box's right edge is at the main box's left edge, at the same top,
    /// both moved up when the second would leave the viewport at the bottom; with no room at the left it is at 0
    /// and the main box moves right to its edge.
    pub fn paint_sections(
        &mut self,
        windows: &Windows,
        ui: &mut WindowManager,
        metrics: &mut impl TextMetrics,
        (rows, sections, (uv, point)): (&Rows, &TooltipSections, ([f32; 4], CursorPosition)),
        (main, compare): (Sectioned, Option<Sectioned>),
    ) {
        let Some(id) = windows.id(INFO) else { return };
        let Some(bindings) = windows.bindings(INFO) else {
            return;
        };
        let scale = ui.scale();
        if self.scale.replace(scale) != Some(scale) {
            self.metrics.clear();
            self.widths.clear();
        }
        let second = compare.and_then(|content| Some((self.compare_window(ui, id)?, content)));
        if second.is_none() {
            self.hide_compare(ui);
        }
        let Some(plan) = self.plan(ui, id, (bindings, sections, rows), metrics, &main) else {
            return self.hide_item_boxes(windows, ui);
        };
        let second = second.and_then(|(compare, content)| {
            let plan = self.plan(ui, compare, (bindings, sections, rows), metrics, &content)?;
            Some((compare, plan, content))
        });
        let [_, vh] = ui.viewport().map(|n| i32::try_from(n).unwrap_or(i32::MAX));
        let [x, y] = pointer(point);
        let [width, height] = plan.size;
        let mut origin = [x.saturating_sub(width).max(0), y.saturating_sub(height).max(0)];
        let second = second.map(|(compare, plan, content)| {
            let [width, height] = plan.size;
            if origin[1].saturating_add(height) > vh {
                origin[1] = vh.saturating_sub(height).max(0);
            }
            let mut left = origin[0].saturating_sub(width);
            if left < 0 {
                left = 0;
                origin[0] = width;
            }
            (compare, plan, content, [left, origin[1]])
        });
        self.apply(ui, id, &plan, origin, (&main, uv));
        match second {
            Some((compare, plan, content, origin)) => {
                self.apply(ui, compare, &plan, origin, (&content, uv));
            }
            None => self.hide_compare(ui),
        }
    }

    /// IWN-058A: the second copy of `item_info`'s layout, made again when the first's layout changes.
    fn compare_window(&mut self, ui: &mut WindowManager, main: WindowId) -> Option<WindowId> {
        let window = ui.window(main)?;
        let asset = window.layout_asset()?.to_owned();
        let nation = window.tree.nation().unwrap_or(0);
        if let Some(id) = self.compare {
            if ui.window(id).and_then(|window| window.layout_asset()) == Some(asset.as_str()) {
                return Some(id);
            }
            ui.drop_window(id);
            self.compare = None;
        }
        let id = ui.instantiate_layout(INFO, nation)?;
        self.compare = Some(id);
        Some(id)
    }

    /// The width `text` measures in `font`.
    fn width_of(&mut self, metrics: &mut impl TextMetrics, font: &Font, factor: f32, text: &str) -> i32 {
        if let Some((_, _, width)) = self
            .widths
            .iter()
            .find(|(known, known_font, _)| known == text && known_font == font)
        {
            return *width;
        }
        let width = metrics.measure(font, factor, text).width.ceil() as i32;
        if self.widths.len() >= WIDTHS {
            self.widths.clear();
        }
        self.widths.push((text.to_owned(), font.clone(), width));
        width
    }

    /// IWN-058: `text` broken at words into parts no wider than `width`, a word wider than that at the character.
    fn wrap(
        &mut self,
        metrics: &mut impl TextMetrics,
        (font, factor): (&Font, f32),
        text: &str,
        width: i32,
    ) -> Vec<String> {
        let mut parts = Vec::new();
        let mut current = String::new();
        for word in text.split(' ').filter(|word| !word.is_empty()) {
            let joined = if current.is_empty() {
                word.to_owned()
            } else {
                format!("{current} {word}")
            };
            if self.width_of(metrics, font, factor, &joined) <= width {
                current = joined;
                continue;
            }
            if !current.is_empty() {
                parts.push(std::mem::take(&mut current));
            }
            // A word wider than the box breaks at the character, each part at least one character.
            let mut rest = word;
            while self.width_of(metrics, font, factor, rest) > width {
                let mut cut = rest.chars().next().map_or(0, char::len_utf8);
                for (index, _) in rest.char_indices().skip(1) {
                    if self.width_of(metrics, font, factor, &rest[..index]) > width {
                        break;
                    }
                    cut = index;
                }
                if cut >= rest.len() {
                    break;
                }
                parts.push(rest[..cut].to_owned());
                rest = &rest[cut..];
            }
            current = rest.to_owned();
        }
        if !current.is_empty() || parts.is_empty() {
            parts.push(current);
        }
        parts
    }

    /// IWN-058: lays out `content` in window `id`'s tree: W, the lines section by section in the line controls, the
    /// bars after the sections `bar_after` names, the header, the backs and the height. None without a line control.
    fn plan(
        &mut self,
        ui: &WindowManager,
        id: WindowId,
        (bindings, sections, rows): (&Bindings, &TooltipSections, &Rows),
        metrics: &mut impl TextMetrics,
        content: &Sectioned,
    ) -> Option<Plan> {
        let tree = &ui.window(id)?.tree;
        let nodes = Nodes::find(bindings, tree, sections);
        let first = *nodes.lines.first()?;
        let font_of = |node: NodeId, style: &str| match tree.node(node).map(|node| &node.kind) {
            Some(NodeKind::Text(text)) => Some(styled_font(
                &text.font,
                rows.tooltip_styles.get(style),
                style == "title",
            )),
            _ => None,
        };
        let scale = ui.scale();
        let factor = scale.factor() as f32;
        // W: `narrow`, or `wide` past `chars` characters, and at least the longest line; wrapped rows break to it.
        let TooltipWidth { narrow, wide, chars } = sections.width;
        let chars = usize::try_from(chars).unwrap_or(usize::MAX);
        let long = content
            .lines
            .iter()
            .any(|(line, meta)| !meta.wrap && line.text.chars().count() > chars);
        let mut width = scale.pixels(if long { wide } else { narrow });
        for (line, _) in content.lines.iter().filter(|(_, meta)| !meta.wrap) {
            let font = font_of(first, &line.style)?;
            width = width.max(self.width_of(metrics, &font, factor, &line.text));
        }
        let mut expanded = Vec::with_capacity(content.lines.len());
        for (line, meta) in &content.lines {
            if meta.wrap {
                let font = font_of(first, &line.style)?;
                for part in self.wrap(metrics, (&font, factor), &line.text, width) {
                    let line = Line {
                        text: part,
                        ..line.clone()
                    };
                    expanded.push((line, meta.section));
                }
            } else {
                expanded.push((line.clone(), meta.section));
            }
        }
        let mut lines = Vec::with_capacity(expanded.len());
        let mut in_section = Vec::with_capacity(expanded.len());
        for (&node, (line, section)) in nodes.lines.iter().zip(expanded) {
            let (Some(rect), Some(font)) = (tree.layout_rect(node), font_of(node, &line.style)) else {
                break;
            };
            lines.push((node, sized(rect, width), font, line));
            in_section.push(section);
        }
        let unused = nodes.lines.iter().skip(lines.len()).copied().collect();
        let [_, _, _, first_bottom] = tree.layout_rect(first)?;
        let icon_width = nodes
            .icon
            .and_then(|icon| tree.layout_rect(icon))
            .map_or(0, |[left, _, right, _]| right.saturating_sub(left));
        let last_bottom = lines.last().map_or(first_bottom, |(_, rect, ..)| rect[3]);
        let height = last_bottom.saturating_add(scale.pixels(sections.bottom));
        let root_width = width.saturating_add(scale.pixels(sections.root_extra));
        let mut bars: Vec<_> = nodes.bars.iter().map(|&node| (node, None)).collect();
        if content.bars {
            let mut next = bars.iter_mut();
            for (index, ((_, rect, ..), &section)) in lines.iter().zip(&in_section).enumerate() {
                let ends = in_section.get(index + 1) != Some(&section);
                if !ends || !sections.bar_after.contains(&section) {
                    continue;
                }
                let Some((node, shown)) = next.next() else { break };
                let Some([left, top, _, bottom]) = tree.layout_rect(*node) else {
                    continue;
                };
                let bar_top = rect[3].saturating_sub(scale.pixels(3));
                *shown = Some([
                    left,
                    bar_top,
                    left.saturating_add(width),
                    bar_top.saturating_add(bottom.saturating_sub(top)),
                ]);
            }
        }
        let backs = nodes
            .backs
            .iter()
            .filter_map(|&node| {
                let [left, top, _, _] = tree.layout_rect(node)?;
                let right = left.saturating_add(width.saturating_add(scale.pixels(sections.back_extra)));
                Some((node, [left, top, right, top.saturating_add(height)]))
            })
            .collect();
        let header = nodes
            .header
            .iter()
            .zip(Header::FIELDS)
            .filter_map(|(node, field)| {
                let node = (*node)?;
                let rect = tree.layout_rect(node)?;
                let mut rect = sized(rect, width);
                // Q-2599: `name` keeps its left edge and is narrower than W by the icon's width.
                if field == super::HeaderField::Name {
                    rect[2] = rect[2].saturating_sub(icon_width);
                }
                Some((node, rect, field))
            })
            .collect();
        // Q-2599: the durability bar keeps its size and moves, with the pictures it is drawn with, so that its right edge
        // is W from the root's left edge.
        let mut durability_pictures = Vec::new();
        let durability_bar = nodes.durability_bar.and_then(|node| {
            let [left, top, right, bottom] = tree.layout_rect(node)?;
            let shift = width.saturating_sub(right);
            let mut pending: Vec<NodeId> = tree.node(node)?.children().to_vec();
            while let Some(picture) = pending.pop() {
                if let Some([l, t, r, b]) = tree.layout_rect(picture) {
                    durability_pictures
                        .push((picture, [l.saturating_add(shift), t, r.saturating_add(shift), b]));
                }
                pending.extend(
                    tree.node(picture)
                        .into_iter()
                        .flat_map(|node| node.children().iter().copied()),
                );
            }
            Some((node, [left.saturating_add(shift), top, width, bottom]))
        });
        // Q-2599: the images directly under the root that the lists and the header don't name are W wide from their own
        // left edge at their own height.
        let named: Vec<NodeId> = nodes
            .bars
            .iter()
            .chain(&nodes.backs)
            .copied()
            .chain(nodes.icon)
            .collect();
        let fixed = tree
            .root()
            .and_then(|root| tree.node(root))
            .map(|root| root.children().to_vec())
            .unwrap_or_default()
            .into_iter()
            .filter(|node| !named.contains(node))
            .filter(|&node| {
                matches!(
                    tree.node(node).map(|node| &node.kind),
                    Some(NodeKind::Image { .. })
                )
            })
            .filter_map(|node| Some((node, sized(tree.layout_rect(node)?, width))))
            .collect();
        Some(Plan {
            size: [root_width, height],
            lines,
            unused,
            bars,
            backs,
            header,
            durability_bar,
            durability_pictures,
            fixed,
            icon: nodes.icon,
        })
    }

    /// Shows window `id` at `origin` with `plan`'s rectangles and `content`'s texts.
    fn apply(
        &mut self,
        ui: &mut WindowManager,
        id: WindowId,
        plan: &Plan,
        [x, y]: [i32; 2],
        (content, uv): (&Sectioned, [f32; 4]),
    ) {
        let [width, height] = plan.size;
        let rect = [x, y, x.saturating_add(width), y.saturating_add(height)];
        ui.show_passive(id);
        ui.move_to(id, [x, y]);
        ui.set_region(id, rect);
        let Some(window) = ui.window_mut(id) else { return };
        let tree = &mut window.tree;
        let at = |[left, top, right, bottom]: Rect| {
            [
                x.saturating_add(left),
                y.saturating_add(top),
                x.saturating_add(right),
                y.saturating_add(bottom),
            ]
        };
        for (node, rect, font, line) in &plan.lines {
            let Some(node) = tree.node_mut(*node) else {
                continue;
            };
            let NodeKind::Text(text) = &mut node.kind else {
                continue;
            };
            text.font = font.clone();
            text.colour = line.colour;
            text.single_line = true;
            text.align = match line.align {
                Align::Centre => HorizontalAlign::Centre,
                Align::Left => HorizontalAlign::Left,
                Align::Right => HorizontalAlign::Right,
            };
            node.rect = at(*rect);
            node.text = Some(line.text.clone());
            node.hidden = false;
        }
        for node in &plan.unused {
            if let Some(node) = tree.node_mut(*node) {
                node.text = Some(String::new());
                node.hidden = true;
            }
        }
        for (node, rect) in &plan.bars {
            if let Some(rect) = rect {
                image::set_rect(tree, *node, at(*rect));
            }
            tree.set_hidden(*node, rect.is_none());
        }
        for (node, rect) in plan.backs.iter().chain(&plan.fixed) {
            image::set_rect(tree, *node, at(*rect));
        }
        for (node, rect) in &plan.durability_pictures {
            if let Some(picture) = tree.node_mut(*node) {
                picture.rect = at(*rect);
            }
        }
        for &(node, rect, field) in &plan.header {
            let field = content.header.get(field);
            let Some(node_ref) = tree.node_mut(node) else {
                continue;
            };
            node_ref.rect = at(rect);
            node_ref.text = Some(field.map(|(text, _)| text.clone()).unwrap_or_default());
            if let NodeKind::Text(text) = &mut node_ref.kind {
                let authored = *self.colours.entry((id, node)).or_insert(text.colour);
                text.colour = field.and_then(|(_, colour)| *colour).unwrap_or(authored);
            }
        }
        if let Some((node, rect)) = plan.durability_bar {
            if let Some(bar) = tree.node_mut(node) {
                bar.rect = at(rect);
                if let (Some((current, max)), ControlState::Progress(progress)) =
                    (content.durability, &mut bar.control)
                {
                    let max = i32::try_from(max).unwrap_or(i32::MAX);
                    let current = i32::try_from(current).unwrap_or(i32::MAX).min(max);
                    progress.set(0, max, current);
                }
            }
            tree.set_hidden(node, content.durability.is_none());
        }
        if let Some(node) = plan.icon {
            tree.set_hidden(node, content.icon.is_none());
            let draws = content.icon.iter().map(|asset| RuntimeDraw::Icon {
                slot: node,
                asset: asset.clone(),
                uv,
            });
            tree.set_runtime_draws(draws.collect());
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
