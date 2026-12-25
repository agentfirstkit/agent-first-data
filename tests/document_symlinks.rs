//! `SymlinkPolicy::NoFollow` holds in every build, whatever features it has.

#![cfg(any(unix, windows))]

use agent_first_data::document::{DocumentError, DocumentFile, OpenOptions};
use agent_first_data::file::SymlinkPolicy;

#[test]
fn no_follow_refuses_a_symlink_and_opens_a_regular_file() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target.json");
    let link = dir.path().join("link.json");
    std::fs::write(&target, r#"{"k": "v"}"#).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &link).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(&target, &link).unwrap();

    for policy in [SymlinkPolicy::Follow, SymlinkPolicy::NoFollow] {
        assert!(
            DocumentFile::open(&target, OpenOptions::new().symlinks(policy)).is_ok(),
            "{policy:?}"
        );
    }
    assert!(DocumentFile::open(&link, OpenOptions::new()).is_ok());
    let error = DocumentFile::open(&link, OpenOptions::new().symlinks(SymlinkPolicy::NoFollow))
        .unwrap_err();
    assert!(
        matches!(&error, DocumentError::File(error) if error.reason() == Some("symlink")),
        "{error}"
    );
}
