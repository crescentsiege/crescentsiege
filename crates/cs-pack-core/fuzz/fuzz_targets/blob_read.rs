#![no_main]

use libfuzzer_sys::fuzz_target;

use std::{fs, path::PathBuf, sync::OnceLock};

use cs_pack_core::{BlobHash, BlobStore, Limits};
use tempfile::TempDir;

static STORE: OnceLock<(TempDir, BlobStore, BlobHash, PathBuf)> = OnceLock::new();

fn fuzz_input(data: &[u8]) {
    let (_, store, hash, path) = STORE.get_or_init(|| {
        let root = tempfile::tempdir().unwrap();
        let limits = Limits {
            max_asset_size: 64 * 1024,
            ..Limits::default()
        };
        let store = BlobStore::new(root.path(), limits);
        let hash = BlobHash::digest(b"blob fuzz seed");
        let path = store.blob_path(hash);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        (root, store, hash, path)
    });
    fs::write(path, data).unwrap();
    // Match a frame's stated size when possible to exercise decompression and hash verification.
    let expected_size = zstd::zstd_safe::get_frame_content_size(data)
        .ok()
        .flatten()
        .unwrap_or(0);
    if let Ok(bytes) = store.read(*hash, expected_size) {
        assert_eq!(bytes, b"blob fuzz seed");
    }
}

fuzz_target!(|data: &[u8]| fuzz_input(data));
