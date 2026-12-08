//! Original terrain, zone and environment source fixtures for the synthetic package.

use crate::textures::GeneratedFile;

const INPUT_PREFIX: &str = "world-inputs/";
const TERRAIN_SOURCE: &str = "terrain/synthetic.terrain.toml";
const ZONE_SOURCE: &str = "zones/synthetic.zone.toml";

// The terrain source emits four colour records and one light-map texture.
pub(crate) const DERIVED_ASSET_COUNTS: [(&str, usize); 3] = [("terrain", 1), ("texture", 5), ("zone", 1)];

pub(crate) fn is_build_input(path: &str) -> bool {
    path.starts_with(INPUT_PREFIX) || matches!(path, TERRAIN_SOURCE | ZONE_SOURCE)
}

pub(crate) fn generate_all() -> Vec<GeneratedFile> {
    let mut files: Vec<_> = [
        (
            TERRAIN_SOURCE,
            include_bytes!("../fixtures/world/synthetic.terrain.toml").as_slice(),
        ),
        (
            ZONE_SOURCE,
            include_bytes!("../fixtures/world/synthetic.zone.toml").as_slice(),
        ),
        (
            "zones/synthetic.cszsrv",
            include_bytes!("../fixtures/world/synthetic.cszsrv").as_slice(),
        ),
        (
            "zones/synthetic-second.cszsrv",
            include_bytes!("../fixtures/world/synthetic-second.cszsrv").as_slice(),
        ),
        (
            "environment/synthetic.csenv",
            include_bytes!("../fixtures/world/synthetic.csenv").as_slice(),
        ),
        (
            "tables/zones.toml",
            include_bytes!("../fixtures/world/zones.toml").as_slice(),
        ),
        (
            "world-inputs/tiles.png",
            include_bytes!("../fixtures/world/tiles.png").as_slice(),
        ),
        (
            "world-inputs/colour.png",
            include_bytes!("../fixtures/world/colour.png").as_slice(),
        ),
        (
            "world-inputs/light-map.png",
            include_bytes!("../fixtures/world/light-map.png").as_slice(),
        ),
    ]
    .into_iter()
    .map(|(id, bytes)| GeneratedFile {
        id: id.into(),
        bytes: bytes.to_vec(),
    })
    .collect();
    let heights = (0..33)
        .flat_map(|z| {
            (0..33).flat_map(move |x| {
                let height = ((x + 2 * z) % 17) as f32 / 16.0;
                height.to_le_bytes()
            })
        })
        .collect();
    files.push(GeneratedFile {
        id: "world-inputs/height.f32".into(),
        bytes: heights,
    });
    files
}
