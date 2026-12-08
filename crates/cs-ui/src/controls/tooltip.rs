//! A single rested-pointer overlay (UIS-040).

use cs_formats::layout::{Font, LayoutNode, NodeKind, Residency, Text};

use crate::{
    draw::UiTexture,
    input::CursorPosition,
    placement::UiScale,
    text::{TextError, TextFrame, TextMetrics},
    windows::TooltipTarget,
};

use super::{fill, outline, text::StyledText};

#[derive(Debug, Default)]
pub(super) struct Tooltip {
    point: Option<CursorPosition>,
    target: Option<TooltipTarget>,
    hovered: f64,
    still: bool,
}

impl Tooltip {
    pub fn update(
        &mut self,
        point: Option<CursorPosition>,
        target: Option<&TooltipTarget>,
        dt: f64,
        delay: f64,
    ) {
        self.still = point == self.point;
        if !self.still && self.hovered >= delay {
            self.hovered = 0.0;
        } else {
            self.hovered += dt;
        }
        self.point = point;
        self.target = target.cloned();
    }

    pub fn ready(&self, delay: f64) -> Option<(CursorPosition, &TooltipTarget)> {
        (self.still && self.hovered >= delay)
            .then(|| Some((self.point?, self.target.as_ref()?)))
            .flatten()
    }
}

pub(super) struct Placement {
    pub cursor: CursorPosition,
    pub viewport: [u32; 2],
    pub scale: UiScale,
    pub single_line_max: usize,
    pub colour: Option<u32>,
}

pub(super) fn draw(
    frame: &mut TextFrame<'_>,
    root: Option<&LayoutNode>,
    value: &str,
    placement: Placement,
) -> Result<(), TextError> {
    let Placement {
        cursor,
        viewport,
        scale,
        single_line_max,
        colour,
    } = placement;
    let fallback = Text {
        font: Font {
            role: "ui".into(),
            size: 10.0,
            bold: false,
            italic: false,
        },
        colour: 0xffff_ffff,
        text: None,
        line_spacing: 0,
        single_line: true,
        align: Default::default(),
        valign: Default::default(),
        shadow: false,
    };
    let template = root.map(body);
    let spec = template
        .and_then(|node| {
            node.children.iter().find_map(|child| {
                if let NodeKind::Text(spec) = &child.kind {
                    Some(spec)
                } else {
                    None
                }
            })
        })
        .unwrap_or(&fallback);
    let factor = scale.factor() as f32;
    let cell = frame.measure(&spec.font, factor, "").line_height;
    if cell <= 0.0 || value.is_empty() {
        return Ok(());
    }
    let styled = StyledText::new(value, None, &spec.font, colour.unwrap_or(0xffff_ffff), factor);
    let [vw, vh] = viewport.map(|n| n as f32);
    let line_feed = value.contains('\n');
    let single = value.len() < single_line_max && !line_feed;
    let inner_width = (vw - 12.0).max(0.0);
    let limit = if single {
        inner_width
    } else {
        inner_width.min(500.0)
    };
    let lines = styled.lines(frame, limit, single);
    let advance = (cell + scale.pixels(spec.line_spacing) as f32).max(1.0);
    let width = (lines.iter().map(super::text::Line::width).fold(0.0, f32::max) + 12.0).min(vw);
    let height = (cell + lines.len().saturating_sub(1) as f32 * advance + 12.0).min(vh);
    let x = (cursor.x as f32 - width / 2.0).floor().clamp(0.0, vw - width);
    let y = (cursor.y as f32 - 10.0 - height).floor().clamp(0.0, vh - height);
    let bounds = [x, y, x + width, y + height];
    let image = template.and_then(background);
    if let Some(LayoutNode {
        kind: NodeKind::Image {
            texture: Some(asset),
            uv,
            ..
        },
        ..
    }) = image
    {
        frame.draw_list().quads.push(crate::draw::UiQuad {
            texture: UiTexture::Asset(asset.clone()),
            rect: bounds,
            uv: *uv,
            colour: 0xffff_ffff,
            filter: scale.filter(),
        });
    } else {
        fill(frame.draw_list(), bounds, 0x8000_0000);
        outline(frame.draw_list(), bounds, 0xff80_8080);
        outline(
            frame.draw_list(),
            [x + 1.0, y + 1.0, x + width - 1.0, y + height - 1.0],
            0xffc0_c0c0,
        );
    }
    let inset = if line_feed { 0.0 } else { 6.0 };
    let clip = [x + inset, y + inset, x + width - inset, y + height - inset];
    for (index, line) in lines.iter().enumerate() {
        let top = y + inset + index as f32 * advance;
        if top >= clip[3] {
            break;
        }
        let left = if single {
            x + (width - line.width()) / 2.0
        } else {
            clip[0]
        };
        styled.draw(frame, line, [left, top], spec.shadow, clip)?;
    }
    Ok(())
}

fn body(root: &LayoutNode) -> &LayoutNode {
    if matches!(root.kind, NodeKind::Tooltip) {
        root
    } else {
        root.children
            .iter()
            .find(|child| matches!(child.kind, NodeKind::Tooltip))
            .unwrap_or(root)
    }
}

fn background(body: &LayoutNode) -> Option<&LayoutNode> {
    body.children
        .iter()
        .find(|child| !child.hidden && matches!(child.kind, NodeKind::Image { texture: Some(_), .. }))
}

pub(super) fn background_asset(root: &LayoutNode) -> Option<(&str, Residency)> {
    let body = body(root);
    let background = background(body)?;
    let NodeKind::Image {
        texture: Some(asset), ..
    } = &background.kind
    else {
        return None;
    };
    let policy = [background.resident, body.resident, root.resident]
        .into_iter()
        .find(|&policy| policy != Residency::OnOpen)
        .unwrap_or_default();
    Some((asset, policy))
}

pub(super) fn layout<'a>(
    windows: &'a crate::windows::WindowManager,
    custom: Option<&'a LayoutNode>,
) -> Option<&'a LayoutNode> {
    custom.or_else(|| windows.registered_layout("tooltip", 0).map(|layout| &layout.root))
}
