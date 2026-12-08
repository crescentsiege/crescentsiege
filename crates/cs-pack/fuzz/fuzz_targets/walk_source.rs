#![no_main]

use cs_formats::walk::WalkGrid;
use libfuzzer_sys::fuzz_target;

// Exercise the same recipe parser and PNG decoder used by the package builder.
#[allow(dead_code)]
#[path = "../../src/build/walk_grid/source.rs"]
mod source;

const RECIPE: &[u8] = b"origin = [0, 0]\ncell = 1\nz_high_closed = false\nimage = 'mask.png'\n";

fuzz_target!(|data: &[u8]| {
    let Some((&mode, bytes)) = data.split_first() else {
        return;
    };
    if mode == 0 {
        let _ = source::Recipe::parse(bytes);
    } else {
        let recipe = source::Recipe::parse(RECIPE).unwrap();
        if let Ok((header, cells)) = recipe.decode_image(bytes, 64 * 1024) {
            let grid = WalkGrid { header, cells };
            let encoded = grid.to_bytes().unwrap();
            assert_eq!(grid, WalkGrid::from_slice(&encoded).unwrap());
        }
    }
});
