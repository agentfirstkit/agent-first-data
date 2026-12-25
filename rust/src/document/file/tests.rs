#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]
use super::*;
use crate::file::ExistingTarget;

fn write_temp(dir: &Path, name: &str, contents: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, contents).unwrap();
    path
}

#[test]
fn round_trip_open_json() {
    let dir = tempfile::tempdir().unwrap();
    let contents = r#"{"host": "example.com", "port": 993}"#;
    let path = write_temp(dir.path(), "config.json", contents);

    let doc = DocumentFile::open(&path, OpenOptions::new()).unwrap();

    assert_eq!(doc.format(), Format::Json);
    assert_eq!(
        doc.value().get("host").and_then(Value::as_str),
        Some("example.com")
    );
    assert_eq!(doc.source(), contents);
}

#[test]
fn value_at_reads_a_nested_address() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_temp(
        dir.path(),
        "config.json",
        r#"{"database": {"url": "postgres://x"}}"#,
    );
    let doc = DocumentFile::open(&path, OpenOptions::new()).unwrap();

    assert_eq!(
        doc.value_at("/database/url").unwrap(),
        Value::String("postgres://x".to_string())
    );
    assert_eq!(
        doc.value_at("/database/missing").unwrap_err().code(),
        "document_path_not_found"
    );
}

#[test]
fn open_enforces_size_and_regular_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_temp(dir.path(), "config.json", r#"{"k": "v"}"#);

    // Within the cap: opens normally.
    assert!(DocumentFile::open(&path, OpenOptions::new().max_bytes(1024)).is_ok());

    // Over the cap: rejected without parsing, under its own code so a
    // caller enforcing a size budget need not match on the message.
    let err = DocumentFile::open(&path, OpenOptions::new().max_bytes(4)).unwrap_err();
    assert_eq!(err.code(), "input_too_large");

    // A directory is not a regular file, and that is a different failure.
    let dir_err =
        DocumentFile::open(dir.path(), OpenOptions::new().format(Format::Json)).unwrap_err();
    assert_eq!(dir_err.code(), "file_unsupported_operation");

    // Missing is different again — the three must stay distinguishable.
    let missing =
        DocumentFile::open(dir.path().join("absent.json"), OpenOptions::new()).unwrap_err();
    assert_eq!(missing.code(), "file_io_failed");
    assert!(matches!(
        &missing,
        DocumentError::File(FileError::Io { source, .. })
            if source.kind() == std::io::ErrorKind::NotFound
    ));

    // Nothing asked for a limit, and there is one all the same.
    let large = dir.path().join("large.json");
    fs::File::create(&large)
        .unwrap()
        .set_len(crate::document::DEFAULT_MAX_BYTES + 1)
        .unwrap();
    let err = DocumentFile::open(&large, OpenOptions::new()).unwrap_err();
    assert_eq!(err.code(), "input_too_large");
}

#[cfg(unix)]
#[test]
fn open_can_atomically_refuse_a_symlink() {
    let dir = tempfile::tempdir().unwrap();
    let target = write_temp(dir.path(), "target.json", r#"{"k": "v"}"#);
    let link = dir.path().join("link.json");
    std::os::unix::fs::symlink(&target, &link).unwrap();

    assert!(DocumentFile::open(&link, OpenOptions::new()).is_ok());
    let error = DocumentFile::open(&link, OpenOptions::new().symlinks(SymlinkPolicy::NoFollow))
        .unwrap_err();
    assert_eq!(error.code(), "file_unsupported_operation");
}

#[test]
fn create_atomic_is_no_clobber_and_returns_a_file_handle() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let document = Document::parse(r#"{"port": 993}"#, Format::Json).unwrap();

    let created = DocumentFile::create_atomic(&path, document, CreateOptions::new()).unwrap();
    assert_eq!(created.path(), path);
    assert_eq!(fs::read_to_string(&path).unwrap(), r#"{"port": 993}"#);

    let replacement = Document::parse(r#"{"port": 1024}"#, Format::Json).unwrap();
    let error = DocumentFile::create_atomic(&path, replacement, CreateOptions::new()).unwrap_err();
    assert_eq!(error.code(), "file_target_exists");
    assert_eq!(fs::read_to_string(&path).unwrap(), r#"{"port": 993}"#);
}

#[test]
fn create_atomic_requires_explicit_replace() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_temp(dir.path(), "config.json", r#"{"port": 993}"#);
    let replacement = Document::parse(r#"{"port": 1024}"#, Format::Json).unwrap();

    let created = DocumentFile::create_atomic(
        &path,
        replacement,
        CreateOptions::new().existing_target(ExistingTarget::Replace),
    )
    .unwrap();

    assert_eq!(created.value_at("/port").unwrap(), Value::Integer(1024));
    assert_eq!(fs::read_to_string(&path).unwrap(), r#"{"port": 1024}"#);
}

/// Two write paths must not disagree about permissions. `save()` preserves
/// the target's mode, so a replace does too unless the caller names one —
/// otherwise committing through the other verb silently re-permissions a
/// file, which on a secrets file means widening it.
#[cfg(unix)]
#[test]
fn create_atomic_replace_preserves_the_targets_mode_unless_told_otherwise() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().unwrap();
    let mode_of = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;

    for original in [0o644, 0o600, 0o640] {
        let path = write_temp(dir.path(), &format!("m{original:o}.json"), r#"{"a": 1}"#);
        fs::set_permissions(&path, fs::Permissions::from_mode(original)).unwrap();
        let replacement = Document::parse(r#"{"a": 2}"#, Format::Json).unwrap();
        DocumentFile::create_atomic(
            &path,
            replacement,
            CreateOptions::new().existing_target(ExistingTarget::Replace),
        )
        .unwrap();
        assert_eq!(
            mode_of(&path),
            original,
            "replace must keep the file's mode"
        );
    }

    // An explicit mode still wins.
    let path = write_temp(dir.path(), "explicit.json", r#"{"a": 1}"#);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    let replacement = Document::parse(r#"{"a": 2}"#, Format::Json).unwrap();
    DocumentFile::create_atomic(
        &path,
        replacement,
        CreateOptions::new()
            .existing_target(ExistingTarget::Replace)
            .unix_mode(0o600),
    )
    .unwrap();
    assert_eq!(mode_of(&path), 0o600);

    // A first creation still defaults to owner-only.
    let fresh = dir.path().join("fresh.json");
    let document = Document::parse(r#"{"a": 1}"#, Format::Json).unwrap();
    DocumentFile::create_atomic(&fresh, document, CreateOptions::new()).unwrap();
    assert_eq!(mode_of(&fresh), 0o600);
}

/// A "safe first commit" that installs a file `open` would reject is not
/// safe. The format the path resolves to and the document's own format have
/// to agree before anything is written.
#[cfg(feature = "toml")]
#[test]
fn create_atomic_refuses_a_document_the_path_could_not_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mismatch.toml");
    let document = Document::parse(r#"{"port": 993}"#, Format::Json).unwrap();

    let error = DocumentFile::create_atomic(&path, document, CreateOptions::new()).unwrap_err();

    assert_eq!(error.code(), "document_unsupported_operation");
    assert!(
        !path.exists(),
        "nothing may be written when the check fails"
    );
}

#[cfg(unix)]
#[test]
fn create_atomic_applies_requested_private_mode() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let document = Document::parse(r#"{"port": 993}"#, Format::Json).unwrap();

    DocumentFile::create_atomic(&path, document, CreateOptions::new().unix_mode(0o640)).unwrap();

    let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o640);
}

#[cfg(unix)]
#[test]
fn create_atomic_rejects_invalid_permission_bits_before_writing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let document = Document::parse(r#"{"port": 993}"#, Format::Json).unwrap();

    let error =
        DocumentFile::create_atomic(&path, document, CreateOptions::new().unix_mode(0o1600))
            .unwrap_err();

    assert_eq!(error.code(), "document_invalid_argument");
    assert!(!path.exists());
}

#[cfg(unix)]
#[test]
fn create_atomic_replace_refuses_symlinks_and_hardlinks() {
    let dir = tempfile::tempdir().unwrap();
    let target = write_temp(dir.path(), "target.json", r#"{"port": 993}"#);
    let symlink = dir.path().join("symlink.json");
    std::os::unix::fs::symlink(&target, &symlink).unwrap();
    let replacement = Document::parse(r#"{"port": 1024}"#, Format::Json).unwrap();

    let symlink_error = DocumentFile::create_atomic(
        &symlink,
        replacement.clone(),
        CreateOptions::new().existing_target(ExistingTarget::Replace),
    )
    .unwrap_err();
    assert_eq!(symlink_error.code(), "file_unsupported_operation");
    assert_eq!(fs::read_to_string(&target).unwrap(), r#"{"port": 993}"#);

    let hardlink = dir.path().join("hardlink.json");
    fs::hard_link(&target, &hardlink).unwrap();
    let hardlink_error = DocumentFile::create_atomic(
        &hardlink,
        replacement,
        CreateOptions::new().existing_target(ExistingTarget::Replace),
    )
    .unwrap_err();
    assert_eq!(hardlink_error.code(), "file_unsupported_operation");
    assert_eq!(fs::read_to_string(&target).unwrap(), r#"{"port": 993}"#);
}

#[cfg(unix)]
#[test]
fn create_atomic_replace_refuses_a_dangling_symlink() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.json");
    let symlink = dir.path().join("dangling.json");
    std::os::unix::fs::symlink(&missing, &symlink).unwrap();
    let replacement = Document::parse(r#"{"port": 1024}"#, Format::Json).unwrap();

    let error = DocumentFile::create_atomic(
        &symlink,
        replacement,
        CreateOptions::new().existing_target(ExistingTarget::Replace),
    )
    .unwrap_err();

    assert_eq!(error.code(), "file_unsupported_operation");
    assert!(
        fs::symlink_metadata(&symlink)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(!missing.exists());
}

#[test]
fn edit_rolls_back_memory_and_disk_when_the_closure_fails() {
    let dir = tempfile::tempdir().unwrap();
    let original = r#"{"port": 993}"#;
    let path = write_temp(dir.path(), "config.json", original);
    let mut document = DocumentFile::open(&path, OpenOptions::new()).unwrap();

    let error = document
        .edit(
            EditOptions::new(),
            |draft| {
                draft.set("/port", Value::Integer(1024))?;
                Err(DocumentError::InvalidArgument {
                    detail: "validation failed".to_string(),
                })
            },
            |_| Ok(()),
        )
        .unwrap_err();

    assert_eq!(error.code(), "document_invalid_argument");
    assert_eq!(document.source(), original);
    assert_eq!(document.value_at("/port").unwrap(), Value::Integer(993));
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
}

#[test]
fn typed_get_and_set_enforce_the_stated_type() {
    use crate::document::ValueType;
    let dir = tempfile::tempdir().unwrap();
    let path = write_temp(dir.path(), "config.json", r#"{"port": 8080, "host": "x"}"#);
    let mut doc = DocumentFile::open(&path, OpenOptions::new()).unwrap();

    // Typed get: matching type returns, wrong type is a caught error, Json
    // matches anything.
    assert!(doc.value_at_typed("/port", ValueType::Number).is_ok());
    assert_eq!(
        doc.value_at_typed("/port", ValueType::String)
            .unwrap_err()
            .code(),
        "document_type_mismatch"
    );
    assert!(doc.value_at_typed("/host", ValueType::Json).is_ok());

    // Typed set: the literal is validated against the stated type.
    doc.set_typed("/port", Some("9090"), ValueType::Number)
        .unwrap();
    assert_eq!(
        doc.value_at("/port").unwrap(),
        Value::from(serde_json::json!(9090))
    );
    assert_eq!(
        doc.set_typed("/port", Some("not-a-number"), ValueType::Number)
            .unwrap_err()
            .code(),
        "document_invalid_argument"
    );
}

#[test]
fn decode_and_edit_share_one_typed_boundary() {
    #[derive(Debug, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Config {
        port: u16,
    }

    let dir = tempfile::tempdir().unwrap();
    let original = r#"{"port": 8080}"#;
    let path = write_temp(dir.path(), "config.json", original);
    let mut document = DocumentFile::open(&path, OpenOptions::new()).unwrap();

    assert_eq!(document.decode::<Config>().unwrap().port, 8080);

    let error = document
        .edit(
            EditOptions::new(),
            |draft| draft.set("/port", Value::String("invalid".to_string())),
            Document::decode::<Config>,
        )
        .unwrap_err();
    assert_eq!(error.code(), "document_type_mismatch");
    assert_eq!(document.source(), original);
    assert_eq!(fs::read_to_string(&path).unwrap(), original);

    let config = document
        .edit(
            EditOptions::new(),
            |draft| draft.set("/port", Value::Unsigned(9090)),
            Document::decode::<Config>,
        )
        .unwrap();
    assert_eq!(config.port, 9090);
    assert_eq!(document.value_at("/port").unwrap(), Value::Unsigned(9090));
}

/// An edit keeps the file's permissions unless it names others, and a mode
/// that is not one is refused with nothing written.
#[cfg(unix)]
#[test]
fn edit_installs_the_requested_mode_or_keeps_the_files_own() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().unwrap();
    let path = write_temp(dir.path(), "config.json", r#"{"port": 1}"#);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    let mode = || fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    let mut document = DocumentFile::open(&path, OpenOptions::new()).unwrap();
    let mut set = |options: EditOptions, port: i64| {
        document.edit(
            options,
            |draft| draft.set("/port", Value::Integer(port)),
            |_| Ok(()),
        )
    };

    set(EditOptions::new(), 2).unwrap();
    assert_eq!(mode(), 0o644);
    set(EditOptions::new().unix_mode(0o600), 3).unwrap();
    assert_eq!(mode(), 0o600);
    let error = set(EditOptions::new().unix_mode(0o1600), 4).unwrap_err();
    assert_eq!(error.code(), "document_invalid_argument");
    assert_eq!(fs::read_to_string(&path).unwrap(), r#"{"port": 3}"#);
}

#[cfg(feature = "toml")]
#[test]
fn round_trip_open_toml() {
    let dir = tempfile::tempdir().unwrap();
    let contents = "# leading comment\nhost = \"example.com\"\nport = 993\n";
    let path = write_temp(dir.path(), "config.toml", contents);

    let doc = DocumentFile::open(&path, OpenOptions::new()).unwrap();

    assert_eq!(doc.format(), Format::Toml);
    assert_eq!(
        doc.value().get("host").and_then(Value::as_str),
        Some("example.com")
    );
    assert_eq!(doc.source(), contents);
}

#[cfg(feature = "toml")]
#[test]
fn set_scalar_preserves_toml_comments_and_formatting() {
    let dir = tempfile::tempdir().unwrap();
    let contents = "# leading comment\nhost = \"example.com\"\nport = 993 # inline comment\n";
    let path = write_temp(dir.path(), "config.toml", contents);
    let mut doc = DocumentFile::open(&path, OpenOptions::new()).unwrap();

    doc.set("/port", Value::Integer(1024)).unwrap();
    doc.save().unwrap();

    let saved = fs::read_to_string(&path).unwrap();
    assert!(saved.contains("# leading comment"));
    assert!(saved.contains("port = 1024"));
    assert_eq!(
        doc.value().get("port").and_then(Value::as_integer),
        Some(1024)
    );
    assert_eq!(doc.source(), saved);
}

/// A comment documents the value it was written beside. Growing an array
/// must not copy a neighbour's comment onto a value the author never wrote
/// it for, and shrinking must not leave a removed element's comment
/// documenting a survivor. Both are content this module invented.
#[cfg(feature = "toml")]
#[test]
fn toml_array_edits_never_invent_or_misattribute_a_comment() {
    let contents = "paths = [\n  \"one\", # first\n  \"two\", # second\n]\n";

    let mut grown = Document::parse(contents, Format::Toml).unwrap();
    grown
        .set(
            "/paths",
            Value::Array(vec![
                Value::String("a".into()),
                Value::String("b".into()),
                Value::String("c".into()),
            ]),
        )
        .unwrap();
    assert_eq!(
        grown.source(),
        "paths = [\n  \"a\", # first\n  \"b\", # second\n  \"c\",\n]\n",
        "an appended element must carry no comment of its own"
    );

    let mut shrunk = Document::parse(contents, Format::Toml).unwrap();
    shrunk
        .set("/paths", Value::Array(vec![Value::String("only".into())]))
        .unwrap();
    assert_eq!(
        shrunk.source(),
        "paths = [\n  \"only\", # first\n]\n",
        "the surviving element keeps its own comment, not the removed one's"
    );

    // Same length: every comment stays exactly where the author put it.
    let mut replaced = Document::parse(contents, Format::Toml).unwrap();
    replaced
        .set(
            "/paths",
            Value::Array(vec![Value::String("x".into()), Value::String("y".into())]),
        )
        .unwrap();
    assert_eq!(
        replaced.source(),
        "paths = [\n  \"x\", # first\n  \"y\", # second\n]\n"
    );

    // Growing a single-line array keeps the bracket spacing.
    let mut inline = Document::parse("paths = [ \"one\" ]\n", Format::Toml).unwrap();
    inline
        .set(
            "/paths",
            Value::Array(vec![
                Value::String("one".into()),
                Value::String("two".into()),
            ]),
        )
        .unwrap();
    assert_eq!(inline.source(), "paths = [ \"one\", \"two\" ]\n");
}

#[cfg(feature = "toml")]
#[test]
fn set_toml_array_preserves_single_line_decor() {
    let contents = "# before\npaths = [ \"old\", 'second', ] # keep this\nother = 42\n";
    let mut document = Document::parse(contents, Format::Toml).unwrap();

    document
        .set(
            "/paths",
            Value::Array(vec![
                Value::String("new".to_string()),
                Value::String("next".to_string()),
            ]),
        )
        .unwrap();

    assert_eq!(
        document.source(),
        "# before\npaths = [ \"new\", \"next\", ] # keep this\nother = 42\n"
    );
}

#[cfg(feature = "toml")]
#[test]
fn set_toml_array_preserves_multiline_comments_and_trailing_comma() {
    let contents = "paths = [\n  \"one\", # first\n  \"two\", # second\n]\nother = 42\n";
    let mut document = Document::parse(contents, Format::Toml).unwrap();

    document
        .set(
            "/paths",
            Value::Array(vec![
                Value::String("uno".to_string()),
                Value::String("dos".to_string()),
            ]),
        )
        .unwrap();

    assert_eq!(
        document.source(),
        "paths = [\n  \"uno\", # first\n  \"dos\", # second\n]\nother = 42\n"
    );
}

#[cfg(feature = "toml")]
#[test]
fn set_toml_array_element_preserves_its_neighbors() {
    let contents = "paths = [\n  \"one\", # first\n  \"two\", # second\n]\n";
    let mut document = Document::parse(contents, Format::Toml).unwrap();

    document
        .set("/paths/1", Value::String("changed".to_string()))
        .unwrap();

    assert_eq!(
        document.source(),
        "paths = [\n  \"one\", # first\n  \"changed\", # second\n]\n"
    );
}

#[cfg(feature = "toml")]
#[test]
fn set_toml_array_can_become_empty_without_touching_neighbors() {
    let contents = "before = 1\npaths = [ \"one\", ] # list\nafter = 2\n";
    let mut document = Document::parse(contents, Format::Toml).unwrap();

    document.set("/paths", Value::Array(Vec::new())).unwrap();

    assert_eq!(
        document.source(),
        "before = 1\npaths = [ ] # list\nafter = 2\n"
    );
}

#[cfg(feature = "toml")]
#[test]
fn set_toml_inline_table_preserves_layout_and_comments() {
    let contents = "cache = { ttl_s = 1, enabled = true } # cache\nother = 42\n";
    let mut document = Document::parse(contents, Format::Toml).unwrap();
    let replacement = Value::from(serde_json::json!({
        "enabled": false,
        "ttl_s": 60
    }));

    document.set("/cache", replacement).unwrap();

    assert_eq!(
        document.source(),
        "cache = { ttl_s = 60, enabled = false } # cache\nother = 42\n"
    );
}

#[cfg(feature = "toml")]
#[test]
fn set_toml_ordinary_table_preserves_header_and_unrelated_section() {
    let contents =
        "# lead\n[cache] # cache header\nttl_s = 1 # ttl\nenabled = true\n\n[next]\nvalue = 9\n";
    let mut document = Document::parse(contents, Format::Toml).unwrap();
    let replacement = Value::from(serde_json::json!({
        "enabled": false,
        "ttl_s": 60
    }));

    document.set("/cache", replacement).unwrap();

    assert_eq!(
        document.source(),
        "# lead\n[cache] # cache header\nttl_s = 60 # ttl\nenabled = false\n\n[next]\nvalue = 9\n"
    );
}

#[cfg(feature = "toml")]
#[test]
fn set_toml_collection_preserves_unchanged_datetime_syntax() {
    let contents = "[cache]\nexpires_at = 2026-08-04T12:30:00Z\npaths = [\"one\"]\n";
    let mut document = Document::parse(contents, Format::Toml).unwrap();
    let replacement = document.value_at("/cache").unwrap();

    document.set("/cache", replacement).unwrap();

    assert_eq!(document.source(), contents);
}

#[cfg(feature = "toml")]
#[test]
fn set_toml_array_of_tables_to_itself_changes_nothing() {
    let contents = "[[servers]]\nname = \"one\"\n[[servers]]\nname = \"two\"\n";
    let mut document = Document::parse(contents, Format::Toml).unwrap();
    let replacement = document.value_at("/servers").unwrap();

    document.set("/servers", replacement).unwrap();

    assert_eq!(document.source(), contents);
}

#[cfg(feature = "ini")]
#[test]
fn save_writes_source_the_parser_accepts() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_temp(dir.path(), "config.ini", "[db]\nhost=localhost\n");
    let mut doc = DocumentFile::open(&path, OpenOptions::new()).unwrap();

    doc.set("/db/port", Value::String("5432".to_string()))
        .unwrap();
    doc.save().unwrap();

    // A key added to a section that is not the file's last one used to be
    // appended at end of file, re-opening a section that had closed.
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "[db]\nhost=localhost\nport=5432\n"
    );
    assert!(DocumentFile::open(&path, OpenOptions::new()).is_ok());
}

#[cfg(unix)]
#[test]
fn atomic_save_preserves_file_mode() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let path = write_temp(dir.path(), "config.json", r#"{"port": 993}"#);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    let mut doc = DocumentFile::open(&path, OpenOptions::new()).unwrap();

    doc.set("/port", Value::Integer(1024)).unwrap();
    doc.save().unwrap();

    let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o640);
}

#[cfg(unix)]
#[test]
fn symlink_target_is_rejected_for_mutation() {
    let dir = tempfile::tempdir().unwrap();
    let target = write_temp(dir.path(), "target.json", r#"{"port": 993}"#);
    let link = dir.path().join("link.json");
    std::os::unix::fs::symlink(&target, &link).unwrap();

    // Reading through the symlink is fine.
    let mut doc = DocumentFile::open(&link, OpenOptions::new()).unwrap();

    // Editing in memory is fine; committing through the symlink is not.
    doc.set("/port", Value::Integer(1024)).unwrap();
    let err = doc.save().unwrap_err();
    assert!(matches!(
        err,
        DocumentError::File(FileError::Unsupported { .. })
    ));

    // The target file was never touched.
    let target_contents = fs::read_to_string(&target).unwrap();
    assert_eq!(target_contents, r#"{"port": 993}"#);
}

#[test]
fn bytes_name_their_origin_when_there_is_no_document_in_them() {
    let read = |bytes: &[u8]| Document::from_bytes(bytes.to_vec(), Format::Json, "stdin");
    assert_eq!(
        read(br#"{"host": "example.com"}"#)
            .unwrap()
            .value()
            .get("host")
            .and_then(Value::as_str),
        Some("example.com")
    );
    assert!(matches!(
        read(b"").unwrap_err(),
        DocumentError::EmptyInput { origin } if origin == "stdin"
    ));
    assert!(matches!(
        read(b"\"\xff\"").unwrap_err(),
        DocumentError::NotUtf8 { origin, valid_up_to: 1 } if origin == "stdin"
    ));
}

#[test]
fn document_from_str_encode_round_trip() {
    let doc = Document::parse(r#"{"a": 1}"#, Format::Json).unwrap();
    let encoded = doc.encode().unwrap();
    let reparsed = Document::parse(&encoded, Format::Json).unwrap();
    assert_eq!(
        reparsed.value().get("a").and_then(Value::as_integer),
        Some(1)
    );
}

#[test]
fn document_edits_source_in_memory_without_a_file() {
    // The point of the Document/DocumentFile split: source-preserving
    // editing with no file, no I/O, no guards.
    let mut doc = Document::parse("{\n  \"host\": \"old\"\n}\n", Format::Json).unwrap();
    doc.set("/host", Value::String("new".to_string())).unwrap();
    doc.set("/imap/port", Value::Integer(993)).unwrap(); // creates the parent

    assert_eq!(
        doc.source(),
        "{\n  \"host\": \"new\",\n  \"imap\": {\n    \"port\": 993\n  }\n}\n"
    );
    assert_eq!(
        doc.value_at("/imap/port").unwrap(),
        Value::from(serde_json::json!(993))
    );
}

#[test]
fn unset_is_false_for_anything_already_absent() {
    let mut doc = Document::parse(
        r#"{"service":{"host":"example","ports":[80]}}"#,
        Format::Json,
    )
    .unwrap();

    // Absent is absent, at any depth — the answer must not change with the
    // number of segments the caller had to write to name the same nothing.
    assert!(!doc.unset("/service/missing").unwrap());
    assert!(!doc.unset("/missing/parent").unwrap());
    assert!(!doc.unset("/missing/deeply/nested").unwrap());

    // Still errors: these describe a path no document could satisfy, not a
    // document that happens not to carry the key.
    assert!(doc.unset("/service/host/child").is_err()); // through a scalar
    assert!(!doc.unset("/service/ports/9").unwrap()); // nothing at that index
    assert!(doc.unset("/service/~2").is_err()); // malformed syntax
}

#[cfg(feature = "markdown")]
#[test]
fn every_markdown_write_verb_is_refused() {
    let source = "# Title\n\nThe lead.\n";
    let mut doc = Document::parse(source, Format::Markdown).unwrap();

    // Reading is the whole point, and works — including by content, which
    // `value_at` gets from the format's own rule.
    assert_eq!(
        doc.value_at("/h1/0/text").unwrap(),
        Value::String("Title".to_string())
    );
    assert_eq!(
        doc.value_at("/h1/Tit/paragraph/0/text").unwrap(),
        Value::String("The lead.".to_string())
    );

    // Every mutating verb refuses, including the two that would otherwise
    // answer before reaching a backend: `unset` on an absent path (which
    // is `Ok(false)` for a writable format) and `encode`.
    let refusals: Vec<DocumentError> = vec![
        doc.set("/h1/0/text", Value::String("New".to_string()))
            .unwrap_err(),
        doc.add("/preamble", Value::Null).unwrap_err(),
        doc.unset("/h1/0").unwrap_err(),
        doc.unset("/nothing/here").unwrap_err(),
        doc.encode().unwrap_err(),
    ];
    for error in refusals {
        assert_eq!(error.code(), "document_unsupported_operation");
        assert!(
            error.to_string().contains("read-only"),
            "refusal must name the reason: {error}"
        );
    }

    // Nothing was staged by any of them.
    assert_eq!(doc.source(), source);
}

#[cfg(feature = "markdown")]
#[test]
fn markdown_save_never_reaches_disk() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_temp(dir.path(), "README.md", "# Title\n");
    // `.md` resolves to no format, so the reading has to be named.
    assert!(DocumentFile::open(&path, OpenOptions::new()).is_err());

    let doc = DocumentFile::open(&path, OpenOptions::new().format(Format::Markdown)).unwrap();
    // Even an unmodified save, whose bytes would be identical, is refused.
    let error = doc.save().unwrap_err();
    assert_eq!(error.code(), "document_unsupported_operation");
    assert_eq!(fs::read_to_string(&path).unwrap(), "# Title\n");
}

#[test]
fn add_appends_only_to_an_existing_array_and_keeps_identities_unique() {
    use crate::document::ArrayIdentity;
    let source = "{\n  \"rows\": [\n    { \"id\": \"01\" }\n  ],\n  \"name\": \"x\"\n}\n";
    let row = |id: &str| {
        Value::Object(
            [("id".to_string(), Value::String(id.to_string()))]
                .into_iter()
                .collect(),
        )
    };
    let mut doc = Document::parse(source, Format::Json).unwrap();
    doc.declare_identities([ArrayIdentity::new("/rows", "id")]);
    for (path, item, code) in [
        ("/absent", row("a"), "document_path_not_found"),
        ("/name", row("a"), "document_type_mismatch"),
        ("/rows", row("01"), "document_identity_exists"),
        ("/rows", Value::Null, "document_identity_invalid"),
    ] {
        let error = doc.add(path, item).unwrap_err();
        assert_eq!(error.code(), code, "{path}");
        assert_eq!(doc.source(), source, "{path}");
    }
    doc.add("/rows", row("a")).unwrap();
    assert_eq!(doc.value_at("/rows/a").unwrap(), row("a"));
    // Changing an identity into one another element holds is refused.
    let error = doc
        .set("/rows/a/id", Value::String("01".into()))
        .unwrap_err();
    assert_eq!(error.code(), "document_ambiguous_match");
    assert!(doc.unset("/rows/01").unwrap());
    assert!(!doc.unset("/rows/01").unwrap());
    assert!(doc.unset("/name/x").is_err());
    assert_eq!(
        doc.value_at_typed("/rows", crate::document::ValueType::Json)
            .unwrap(),
        Value::Array(vec![row("a")])
    );
}
