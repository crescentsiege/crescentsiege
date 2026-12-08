#![no_main]

// T-SVD-01: Exercise the walk-grid reader with arbitrary bytes and round-trip valid assets.
use cs_formats::walk::{self, WalkGrid};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let valid = walk::validate(data).is_ok();
    match WalkGrid::from_slice(data) {
        Ok(grid) => {
            assert!(valid);
            let encoded = grid.to_bytes().expect("decoded walk grids can be serialized");
            let decoded = WalkGrid::from_slice(&encoded).expect("serialized walk grids can be decoded");
            assert_eq!(decoded, grid);
            let _ = grid.is_walkable(grid.header.origin);
        }
        Err(_) => {
            assert!(!valid);
        }
    }
});
