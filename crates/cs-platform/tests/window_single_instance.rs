//! Single-instance policy (PLAT-053).

use cs_platform::window::{InstanceError, InstancePolicy, LOCK_FILE_NAME, acquire_instance_lock};

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("cs-platform-instance-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn allow_multiple_touches_nothing() {
    let dir = temp_dir("allow");
    let a = acquire_instance_lock(InstancePolicy::AllowMultiple, &dir).unwrap();
    let b = acquire_instance_lock(InstancePolicy::AllowMultiple, &dir).unwrap();
    assert!(a.is_none() && b.is_none());
    assert!(!dir.exists());
}

#[test]
fn forbid_blocks_a_second_client_until_the_first_ends() {
    let dir = temp_dir("forbid").join("realm");
    let first = acquire_instance_lock(InstancePolicy::Forbid, &dir)
        .unwrap()
        .unwrap();
    assert_eq!(first.path(), dir.join(LOCK_FILE_NAME));
    assert!(first.path().exists());

    match acquire_instance_lock(InstancePolicy::Forbid, &dir) {
        Err(InstanceError::AlreadyRunning(path)) => assert_eq!(path, dir.join(LOCK_FILE_NAME)),
        other => panic!("expected AlreadyRunning, got {other:?}"),
    }
    // Allowing several clients is not blocked by a forbidding one.
    assert!(
        acquire_instance_lock(InstancePolicy::AllowMultiple, &dir)
            .unwrap()
            .is_none()
    );

    drop(first);
    let again = acquire_instance_lock(InstancePolicy::Forbid, &dir).unwrap();
    assert!(again.is_some());
    drop(again);
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

#[test]
fn separate_folders_do_not_block_each_other() {
    let base = temp_dir("separate");
    let a = acquire_instance_lock(InstancePolicy::Forbid, &base.join("a")).unwrap();
    let b = acquire_instance_lock(InstancePolicy::Forbid, &base.join("b")).unwrap();
    assert!(a.is_some() && b.is_some());
    drop((a, b));
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn unusable_folder_is_an_error_not_a_panic() {
    let base = temp_dir("file");
    std::fs::create_dir_all(&base).unwrap();
    let file = base.join("not-a-dir");
    std::fs::write(&file, b"x").unwrap();
    match acquire_instance_lock(InstancePolicy::Forbid, &file) {
        Err(InstanceError::Io { .. }) => {}
        other => panic!("expected Io error, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(base);
}
