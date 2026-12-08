use cs_ui::{
    NodeId,
    draw::{UiDrawList, UiFilter, UiQuad, UiTexture},
};

#[derive(Clone, Copy, Default)]
pub(crate) struct Overlay {
    pub(crate) opacity: [Option<(NodeId, f32)>; 5],
    pub(crate) arrow: Option<(NodeId, Arrow)>,
}

#[derive(Clone, Copy)]
pub(crate) struct Arrow {
    pub(crate) centre: [f32; 2],
    pub(crate) bounds: [f32; 4],
    pub(crate) heading: f32,
    pub(crate) colour: u32,
}

impl Overlay {
    pub(crate) fn draw(self, root: NodeId, quads_start: usize, list: &mut UiDrawList) {
        if let Some((arrow_root, arrow)) = self.arrow
            && arrow_root == root
        {
            let [l, t, r, b] = arrow.bounds;
            let size = (b - t) / 60.0;
            let [tip, notch, left, right] =
                cs_render::hud::minimap::arrow_vertices(arrow.centre, size, arrow.heading);
            for points in [[tip, notch, left], [tip, right, notch]] {
                let [[x, y], [a, c], [d, e]] = points.map(|[x, y]| [x.clamp(l, r), y.clamp(t, b)]);
                list.quads.push(UiQuad {
                    texture: UiTexture::SolidTriangle,
                    rect: [x, y, a, c],
                    uv: [d, e, 0.0, 0.0],
                    colour: arrow.colour,
                    filter: UiFilter::Point,
                });
            }
        }
        if let Some((_, opacity)) = self.opacity.into_iter().flatten().find(|(id, _)| *id == root) {
            for quad in list.quads.iter_mut().skip(quads_start) {
                let [alpha, r, g, b] = quad.colour.to_be_bytes();
                quad.colour = u32::from_be_bytes([
                    (f32::from(alpha) * opacity.clamp(0.0, 1.0)).round() as u8,
                    r,
                    g,
                    b,
                ]);
            }
        }
    }
}

pub(crate) struct MapOverlay {
    pub(crate) root: NodeId,
    pub(crate) popups: Vec<NodeId>,
    pub(crate) war: crate::m12::war_status::MapOverlay,
    pub(crate) quads: Vec<UiQuad>,
    pub(crate) tooltip: Option<([f32; 2], String, u32)>,
}
