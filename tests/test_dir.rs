//! Tests for the `TestDir` helper.

mod common;

use common::TestDir;
use std::path::PathBuf;

#[test]
fn the_directory_exists_until_the_value_is_dropped() {
    let dir = TestDir::new("test-dir-lifetime");
    let path: PathBuf = dir.to_path_buf();
    assert!(path.is_dir());
    drop(dir);
    assert!(!path.exists());
}

#[test]
fn two_values_get_different_paths() {
    let a = TestDir::new("test-dir-same-label");
    let b = TestDir::new("test-dir-same-label");
    assert_ne!(a.to_path_buf(), b.to_path_buf());
}

#[test]
fn with_files_writes_nested_files() {
    let dir = TestDir::with_files(
        "test-dir-files",
        &[("a.rift", "one"), ("sub/deep/b.rift", "two")],
    );
    assert_eq!(std::fs::read_to_string(dir.join("a.rift")).unwrap(), "one");
    assert_eq!(
        std::fs::read_to_string(dir.join("sub/deep/b.rift")).unwrap(),
        "two"
    );
}

#[test]
fn a_panic_still_removes_the_directory() {
    let path = std::sync::Mutex::new(PathBuf::new());
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let dir = TestDir::with_files("test-dir-panic", &[("a.rift", "x")]);
        *path.lock().unwrap() = dir.to_path_buf();
        panic!("the test fails");
    }));
    assert!(result.is_err());
    let path = path.into_inner().unwrap();
    assert!(!path.as_os_str().is_empty());
    assert!(!path.exists());
}

#[test]
fn keep_leaves_the_directory_in_place() {
    let path = TestDir::new("test-dir-keep").keep();
    assert!(path.is_dir());
    std::fs::remove_dir_all(&path).unwrap();
}
