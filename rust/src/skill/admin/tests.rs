use super::location::{SKILL_FILE_NAME, personal_skills_dirs, resolve_home};
use super::marker::{generated_by, managed_marker_block};
use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

const SKILL_SOURCE: &str =
    "---\nname: agent-first-test\ndescription: test skill\n---\n\n# Body\n\nrules.\n";

fn spec() -> SkillSpec<'static> {
    SkillSpec {
        name: "agent-first-test",
        source: SKILL_SOURCE,
        title: "Agent-First Test",
        marker_slug: "aftest",
        assets: &[],
    }
}

fn managed_skill_with_body(body: &str) -> String {
    format!(
        "---\nname: agent-first-test\ndescription: test skill\n---\n{}\n\n{body}",
        managed_marker_block(&spec())
    )
}

fn temp_skills_dir(name: &str) -> PathBuf {
    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    std::env::temp_dir().join(format!(
        "afdata_skill_{name}_{}_{}",
        std::process::id(),
        suffix
    ))
}

fn refused(error: &SkillError) -> Vec<SkillRefusalReason> {
    match &error.kind {
        SkillErrorKind::Refused(refusals) => {
            refusals.iter().map(|refusal| refusal.reason).collect()
        }
        other => panic!("not a refusal: {other:?}"),
    }
}

fn options(dir: &Path, force: bool) -> SkillOptions {
    SkillOptions {
        location: SkillLocation::Directory(dir.to_path_buf()),
        force,
    }
}

fn custom_target(dir: &Path) -> SkillTarget {
    let skill_dir = dir.join("agent-first-test");
    SkillTarget {
        scope: None,
        skills_dir: dir.to_path_buf(),
        skill_path: skill_dir.join(SKILL_FILE_NAME),
        skill_dir,
    }
}

#[test]
fn the_marker_follows_the_front_matter() {
    // A block scalar may hold an indented `---`, which closes nothing.
    let frontmatter = "---\nname: agent-first-test\ndescription: |\n  rules\n  ---\n  more\n---\n";
    let source = format!("{frontmatter}# Body\n\n---\n");
    let spec = SkillSpec {
        source: &source,
        ..spec()
    };
    let dir = temp_skills_dir("marker");
    let installed = run_skill_admin(&spec, SkillAction::Install, &options(&dir, false));
    assert!(installed.is_ok(), "{installed:?}");
    let path = dir.join("agent-first-test").join(SKILL_FILE_NAME);
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let block = managed_marker_block(&spec);
    assert_eq!(text, format!("{frontmatter}{block}\n\n# Body\n\n---\n"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn validates_bundled_frontmatter() {
    assert!(crate::skill::validate_skill_named(SKILL_SOURCE, "agent-first-test").is_ok());
}

#[test]
fn rejects_unquoted_colon_space() {
    let bad = "---\nname: x\ndescription: broken: yaml\n---\n";
    assert!(crate::skill::validate_skill(bad).is_err());
}

#[test]
fn install_status_uninstall_directory() {
    let dir = temp_skills_dir("directory");
    let opts = options(&dir, false);
    let skill_path = dir.join("agent-first-test").join(SKILL_FILE_NAME);

    let installed = run_skill_admin(&spec(), SkillAction::Install, &opts);
    assert!(installed.is_ok());
    assert!(skill_path.is_file());
    let text = std::fs::read_to_string(&skill_path).unwrap_or_default();
    assert!(text.contains(&managed_marker_block(&spec())));
    assert!(text.contains("aftest-managed-skill-name: agent-first-test"));
    assert!(text.contains("aftest-managed-skill-owner: aftest"));
    assert!(text.contains("aftest-managed-skill-content-hash-fnv1a64:"));
    assert!(!text.contains("aftest-managed-skill-source-hash-fnv1a64:"));

    let status = run_skill_admin(&spec(), SkillAction::Status, &opts);
    assert!(status.is_ok());
    if let Ok(SkillReport::Status {
        installed_all,
        valid_all,
        current_all,
        targets,
        ..
    }) = status
    {
        assert!(installed_all);
        assert!(valid_all);
        assert!(current_all);
        assert_eq!(targets.first().map(|t| t.scope), Some(None));
        assert_eq!(targets.first().map(|t| t.current), Some(true));
    }

    let removed = run_skill_admin(&spec(), SkillAction::Uninstall, &opts);
    assert!(removed.is_ok());
    assert!(!skill_path.exists());
    let _ = std::fs::remove_dir_all(dir);
}

fn spec_with_assets() -> SkillSpec<'static> {
    const ASSETS: &[SkillAsset] = &[
        SkillAsset {
            path: "references/guide.md",
            contents: "# guide\n",
        },
        SkillAsset {
            path: "references/registry.json",
            contents: "{\"ok\":true}\n",
        },
    ];
    SkillSpec {
        name: "agent-first-test",
        source: SKILL_SOURCE,
        title: "Agent-First Test",
        marker_slug: "aftest",
        assets: ASSETS,
    }
}

#[test]
fn install_writes_and_uninstall_removes_bundled_assets() {
    let dir = temp_skills_dir("assets");
    let opts = options(&dir, false);
    let skill_dir = dir.join("agent-first-test");
    let guide = skill_dir.join("references").join("guide.md");
    let registry = skill_dir.join("references").join("registry.json");

    assert!(run_skill_admin(&spec_with_assets(), SkillAction::Install, &opts).is_ok());
    assert_eq!(
        std::fs::read_to_string(&guide).unwrap_or_default(),
        "# guide\n"
    );
    assert_eq!(
        std::fs::read_to_string(&registry).unwrap_or_default(),
        "{\"ok\":true}\n"
    );

    // A SKILL.md-only install (a bundled asset missing) must report
    // not-current so a plain re-install repopulates it — the exact
    // regression this fixes.
    std::fs::remove_file(&guide).unwrap();
    match run_skill_admin(&spec_with_assets(), SkillAction::Status, &opts) {
        Ok(SkillReport::Status { current_all, .. }) => {
            assert!(
                !current_all,
                "a missing asset must make the skill not-current"
            );
        }
        other => panic!("unexpected status: {other:?}"),
    }
    assert!(run_skill_admin(&spec_with_assets(), SkillAction::Install, &opts).is_ok());
    assert!(guide.is_file(), "re-install must restore the missing asset");

    assert!(run_skill_admin(&spec_with_assets(), SkillAction::Uninstall, &opts).is_ok());
    assert!(!skill_dir.join(SKILL_FILE_NAME).exists());
    assert!(!guide.exists(), "uninstall must remove bundled assets");
    assert!(
        !skill_dir.join("references").exists(),
        "uninstall must remove now-empty asset directories"
    );
    assert!(
        !skill_dir.exists(),
        "uninstall must remove the skill directory"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// Installing what is there already writes nothing and asks for no restart.
#[test]
fn install_says_whether_it_changed_anything() {
    let dir = temp_skills_dir("unchanged");
    let opts = options(&dir, false);
    let skill_dir = dir.join("agent-first-test");
    let guide = skill_dir.join("references").join("guide.md");
    let install = |spec: &SkillSpec| match run_skill_admin(spec, SkillAction::Install, &opts) {
        Ok(SkillReport::Install { targets, hint, .. }) => {
            assert_eq!(hint.is_some(), targets[0].changed);
            assert!(targets[0].status.current);
            targets[0].changed
        }
        other => panic!("unexpected install: {other:?}"),
    };
    let written = |path: &Path| std::fs::metadata(path).unwrap().modified().unwrap();

    assert!(install(&spec_with_assets()));
    let before = [&skill_dir.join(SKILL_FILE_NAME), &guide].map(|path| written(path));
    assert!(!install(&spec_with_assets()));
    let after = [&skill_dir.join(SKILL_FILE_NAME), &guide].map(|path| written(path));
    assert_eq!(before, after);

    // One asset is enough of a change, whether it is rewritten or dropped.
    std::fs::write(&guide, "edited").unwrap();
    assert!(install(&spec_with_assets()));
    assert!(install(&spec_without_registry()));
    assert!(!install(&spec_without_registry()));
    let _ = std::fs::remove_dir_all(dir);
}

fn spec_without_registry() -> SkillSpec<'static> {
    const ASSETS: &[SkillAsset] = &[SkillAsset {
        path: "references/guide.md",
        contents: "# guide\n",
    }];
    SkillSpec {
        assets: ASSETS,
        ..spec_with_assets()
    }
}

#[test]
fn install_removes_assets_an_earlier_bundle_installed_and_this_one_dropped() {
    let dir = temp_skills_dir("stale-assets");
    let opts = options(&dir, false);
    let skill_dir = dir.join("agent-first-test");
    let registry = skill_dir.join("references").join("registry.json");
    let own = skill_dir.join("references").join("notes.md");

    assert!(run_skill_admin(&spec_with_assets(), SkillAction::Install, &opts).is_ok());
    std::fs::write(&own, "mine\n").unwrap();

    // The newer bundle no longer ships registry.json: status must see the
    // leftover, and install must remove exactly that file.
    match run_skill_admin(&spec_without_registry(), SkillAction::Status, &opts) {
        Ok(SkillReport::Status { current_all, .. }) => {
            assert!(!current_all, "a dropped asset left behind is not current");
        }
        other => panic!("unexpected status: {other:?}"),
    }
    match run_skill_admin(&spec_without_registry(), SkillAction::Install, &opts) {
        Ok(SkillReport::Install { targets, .. }) => {
            assert_eq!(targets[0].assets_removed, ["references/registry.json"]);
        }
        other => panic!("unexpected install: {other:?}"),
    }
    assert!(!registry.exists(), "the dropped asset must be removed");
    assert!(own.is_file(), "a file the user put there is not ours");
    match run_skill_admin(&spec_without_registry(), SkillAction::Status, &opts) {
        Ok(SkillReport::Status { current_all, .. }) => assert!(current_all),
        other => panic!("unexpected status: {other:?}"),
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn uninstall_removes_assets_recorded_by_an_earlier_bundle() {
    let dir = temp_skills_dir("stale-uninstall");
    let opts = options(&dir, false);
    let skill_dir = dir.join("agent-first-test");

    assert!(run_skill_admin(&spec_with_assets(), SkillAction::Install, &opts).is_ok());
    assert!(run_skill_admin(&spec_without_registry(), SkillAction::Uninstall, &opts).is_ok());
    assert!(
        !skill_dir.exists(),
        "an asset only the older bundle named must still go with the skill"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_recorded_asset_path_cannot_leave_the_skill_directory() {
    let spec = spec_without_registry();
    let text = managed_skill_contents(&spec).replace(
        "aftest-managed-skill-asset: references/guide.md",
        "aftest-managed-skill-asset: references/guide.md\naftest-managed-skill-asset: ../outside.md",
    );
    assert_eq!(recorded_assets(&spec, &text), vec!["references/guide.md"]);
}

#[test]
fn install_rejects_escaping_asset_path() {
    const ESCAPE: &[SkillAsset] = &[SkillAsset {
        path: "../evil.md",
        contents: "x",
    }];
    let dir = temp_skills_dir("assets-escape");
    let opts = options(&dir, false);
    let spec = SkillSpec {
        name: "agent-first-test",
        source: SKILL_SOURCE,
        title: "Agent-First Test",
        marker_slug: "aftest",
        assets: ESCAPE,
    };
    assert!(
        run_skill_admin(&spec, SkillAction::Install, &opts).is_err(),
        "an asset path escaping the skill dir must be rejected"
    );
    assert!(!dir.join("evil.md").exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn status_reports_stale_install_as_not_current() {
    let dir = temp_skills_dir("stale");
    let opts = options(&dir, false);
    let skill_dir = dir.join("agent-first-test");
    let skill_path = skill_dir.join(SKILL_FILE_NAME);
    assert!(std::fs::create_dir_all(&skill_dir).is_ok());
    // A managed marker but stale body: valid + managed, but not current.
    let stale = managed_skill_with_body("# Body\n\nOLD rules.\n");
    assert!(std::fs::write(&skill_path, stale).is_ok());

    let status = run_skill_admin(&spec(), SkillAction::Status, &opts);
    if let Ok(SkillReport::Status {
        current_all,
        targets,
        ..
    }) = status
    {
        assert!(!current_all);
        if let Some(t) = targets.first() {
            assert!(t.installed);
            assert!(t.valid);
            assert!(t.managed);
            assert!(!t.current);
        }
    }

    // Reinstall makes it current again.
    assert!(run_skill_admin(&spec(), SkillAction::Install, &opts).is_ok());
    let refreshed = std::fs::read_to_string(&skill_path).unwrap_or_default();
    assert!(refreshed.contains(&managed_marker_block(&spec())));
    assert!(!refreshed.contains("<!-- aftest-managed-skill: true -->"));
    if let Ok(SkillReport::Status { targets, .. }) =
        run_skill_admin(&spec(), SkillAction::Status, &opts)
    {
        assert_eq!(targets.first().map(|t| t.current), Some(true));
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn random_text_with_marker_words_is_not_managed() {
    let dir = temp_skills_dir("marker-words");
    let opts = options(&dir, false);
    let skill_dir = dir.join("agent-first-test");
    let skill_path = skill_dir.join(SKILL_FILE_NAME);
    assert!(std::fs::create_dir_all(&skill_dir).is_ok());
    let random = format!(
        "---\nname: agent-first-test\ndescription: test skill\n---\n\nThis mentions {} and {} but is not a generated block.\n",
        generated_by(&spec()),
        "aftest-managed-skill: true"
    );
    assert!(std::fs::write(&skill_path, random).is_ok());

    if let Ok(SkillReport::Status { targets, .. }) =
        run_skill_admin(&spec(), SkillAction::Status, &opts)
    {
        assert_eq!(targets.first().map(|t| t.managed), Some(false));
    }
    assert!(run_skill_admin(&spec(), SkillAction::Install, &opts).is_err());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn old_marker_format_is_not_managed() {
    let dir = temp_skills_dir("old-marker");
    let opts = options(&dir, false);
    let skill_dir = dir.join("agent-first-test");
    let skill_path = skill_dir.join(SKILL_FILE_NAME);
    assert!(std::fs::create_dir_all(&skill_dir).is_ok());
    let old_marker = concat!(
        "---\n",
        "name: agent-first-test\n",
        "description: test skill\n",
        "---\n",
        "<!--\n",
        "Generated by aftest skill install\n",
        "aftest-managed-skill: true\n",
        "aftest-managed-skill-name: agent-first-test\n",
        "aftest-managed-skill-source-hash-fnv1a64: deadbeef\n",
        "-->\n",
        "\n",
        "# Body\n",
        "\n",
        "rules.\n"
    );
    assert!(std::fs::write(&skill_path, old_marker).is_ok());

    if let Ok(SkillReport::Status { targets, .. }) =
        run_skill_admin(&spec(), SkillAction::Status, &opts)
        && let Some(t) = targets.first()
    {
        assert!(t.installed);
        assert!(t.valid);
        assert!(!t.managed);
        assert!(!t.current);
    }
    assert!(run_skill_admin(&spec(), SkillAction::Install, &opts).is_err());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn install_preflight_reports_all_targets_without_writing() {
    let dir = temp_skills_dir("install-preflight");
    let first = custom_target(&dir.join("first"));
    let second = custom_target(&dir.join("second"));
    assert!(std::fs::create_dir_all(&second.skill_dir).is_ok());
    assert!(
        std::fs::write(
            &second.skill_path,
            "---\nname: custom\ndescription: custom\n---\n"
        )
        .is_ok()
    );
    let opts = SkillOptions {
        location: SkillLocation::Standard(SkillScope::Personal),
        force: false,
    };

    let result = preflight_install_targets(&spec(), &opts, &[first, second]);
    assert!(result.is_err());
    let Err(err) = result else {
        return;
    };
    assert_eq!(refused(&err), [SkillRefusalReason::Unmanaged]);
    assert!(!dir.join("first").join("agent-first-test").exists());
    let partial_report = err.partial_report.map(|report| *report);
    assert!(matches!(partial_report, Some(SkillReport::Install { .. })));
    let Some(SkillReport::Install {
        installed,
        targets,
        hint,
        ..
    }) = partial_report
    else {
        return;
    };
    assert!(!installed);
    assert_eq!(hint, None, "nothing was installed to reload");
    assert_eq!(targets.len(), 2);
    assert_eq!(
        targets.first().map(|target| target.status.installed),
        Some(false)
    );
    assert_eq!(
        targets.get(1).map(|target| target.status.installed),
        Some(true)
    );
    assert_eq!(
        targets.get(1).map(|target| target.status.managed),
        Some(false)
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn uninstall_preflight_reports_all_targets_without_removing() {
    let dir = temp_skills_dir("uninstall-preflight");
    let first = custom_target(&dir.join("first"));
    let second = custom_target(&dir.join("second"));
    assert!(std::fs::create_dir_all(&first.skill_dir).is_ok());
    assert!(std::fs::create_dir_all(&second.skill_dir).is_ok());
    assert!(std::fs::write(&first.skill_path, managed_skill_contents(&spec())).is_ok());
    assert!(
        std::fs::write(
            &second.skill_path,
            "---\nname: custom\ndescription: custom\n---\n"
        )
        .is_ok()
    );
    let opts = SkillOptions {
        location: SkillLocation::Standard(SkillScope::Personal),
        force: false,
    };

    let result = preflight_uninstall_targets(&spec(), &opts, &[first, second]);
    assert!(result.is_err());
    let Err(err) = result else {
        return;
    };
    assert_eq!(refused(&err), [SkillRefusalReason::Unmanaged]);
    assert!(
        dir.join("first")
            .join("agent-first-test")
            .join(SKILL_FILE_NAME)
            .exists()
    );
    let partial_report = err.partial_report.map(|report| *report);
    assert!(matches!(
        partial_report,
        Some(SkillReport::Uninstall { .. })
    ));
    let Some(SkillReport::Uninstall {
        removed_any,
        targets,
        ..
    }) = partial_report
    else {
        return;
    };
    assert!(!removed_any);
    assert_eq!(targets.len(), 2);
    assert!(targets.iter().all(|target| !target.removed));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn install_and_uninstall_refuse_unmanaged() {
    let dir = temp_skills_dir("unmanaged");
    let skill_dir = dir.join("agent-first-test");
    let skill_path = skill_dir.join(SKILL_FILE_NAME);
    assert!(std::fs::create_dir_all(&skill_dir).is_ok());
    assert!(std::fs::write(&skill_path, "---\nname: custom\ndescription: custom\n---\n").is_ok());
    let opts = options(&dir, false);

    assert!(run_skill_admin(&spec(), SkillAction::Install, &opts).is_err());
    assert!(run_skill_admin(&spec(), SkillAction::Uninstall, &opts).is_err());
    assert!(skill_path.exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn invalid_spec_slugs_are_rejected_before_path_resolution() {
    for name in ["", "../x", "x/y", ".hidden", "bad_name", "Bad"] {
        let bad = SkillSpec {
            name,
            source: SKILL_SOURCE,
            title: "Bad",
            marker_slug: "aftest",
            assets: &[],
        };
        let opts = options(Path::new("/tmp/afdata"), false);
        assert!(
            run_skill_admin(&bad, SkillAction::Status, &opts).is_err(),
            "{name:?}"
        );
    }

    let bad_marker = SkillSpec {
        name: "agent-first-test",
        source: SKILL_SOURCE,
        title: "Bad",
        marker_slug: "../aftest",
        assets: &[],
    };
    let opts = options(Path::new("/tmp/afdata"), false);
    assert!(run_skill_admin(&bad_marker, SkillAction::Status, &opts).is_err());
}

#[test]
fn frontmatter_name_must_match_spec_name() {
    let bad = SkillSpec {
        name: "agent-first-test",
        source: "---\nname: other-skill\ndescription: test skill\n---\n",
        title: "Bad",
        marker_slug: "aftest",
        assets: &[],
    };
    let dir = temp_skills_dir("frontmatter-name");
    let opts = options(&dir, false);
    assert!(run_skill_admin(&bad, SkillAction::Install, &opts).is_err());
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn symlink_target_is_rejected_by_default_and_force_does_not_follow() {
    use std::os::unix::fs::symlink;

    let dir = temp_skills_dir("symlink-install");
    let opts = options(&dir, false);
    let force_opts = options(&dir, true);
    let skill_dir = dir.join("agent-first-test");
    let skill_path = skill_dir.join(SKILL_FILE_NAME);
    let external = dir.join("external.md");
    assert!(std::fs::create_dir_all(&skill_dir).is_ok());
    assert!(std::fs::write(&external, "external").is_ok());
    assert!(symlink(&external, &skill_path).is_ok());

    assert!(run_skill_admin(&spec(), SkillAction::Install, &opts).is_err());
    assert_eq!(
        std::fs::read_to_string(&external).unwrap_or_default(),
        "external"
    );
    assert!(run_skill_admin(&spec(), SkillAction::Uninstall, &opts).is_err());
    assert!(skill_path.is_symlink());

    assert!(run_skill_admin(&spec(), SkillAction::Install, &force_opts).is_ok());
    assert_eq!(
        std::fs::read_to_string(&external).unwrap_or_default(),
        "external"
    );
    assert!(skill_path.is_file());
    assert!(!skill_path.is_symlink());
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn a_symlinked_skill_directory_never_receives_a_write() {
    use std::os::unix::fs::symlink;

    let dir = temp_skills_dir("symlink-skill-dir");
    let outside = temp_skills_dir("symlink-skill-dir-outside");
    assert!(std::fs::create_dir_all(&dir).is_ok());
    assert!(std::fs::create_dir_all(&outside).is_ok());
    let sentinel = outside.join(SKILL_FILE_NAME);
    assert!(std::fs::write(&sentinel, "sentinel").is_ok());
    // The shape a hostile checkout ships: the skill's own directory is a
    // link somewhere else, and every path below it is a fixed name.
    assert!(symlink(&outside, dir.join("agent-first-test")).is_ok());

    for force in [false, true] {
        let opts = options(&dir, force);
        let err = run_skill_admin(&spec_with_assets(), SkillAction::Install, &opts)
            .expect_err("install through a symlinked skill directory must fail");
        assert_eq!(refused(&err), [SkillRefusalReason::OutsideSkillsDir]);
        assert!(
            run_skill_admin(&spec_with_assets(), SkillAction::Uninstall, &opts).is_err(),
            "uninstall must refuse the same path"
        );
    }

    assert_eq!(
        std::fs::read_to_string(&sentinel).unwrap_or_default(),
        "sentinel",
        "the file outside the skills directory must be untouched"
    );
    assert!(!outside.join("references").exists());
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(outside);
}

#[cfg(unix)]
#[test]
fn a_symlinked_asset_directory_never_receives_a_write() {
    use std::os::unix::fs::symlink;

    let dir = temp_skills_dir("symlink-asset-dir");
    let outside = temp_skills_dir("symlink-asset-dir-outside");
    let skill_dir = dir.join("agent-first-test");
    assert!(std::fs::create_dir_all(&skill_dir).is_ok());
    assert!(std::fs::create_dir_all(&outside).is_ok());
    let sentinel = outside.join("guide.md");
    assert!(std::fs::write(&sentinel, "sentinel").is_ok());
    // One level deeper than the skill directory: the bundled asset tree's
    // own parent is the link.
    assert!(symlink(&outside, skill_dir.join("references")).is_ok());

    let opts = options(&dir, true);
    assert!(run_skill_admin(&spec_with_assets(), SkillAction::Install, &opts).is_err());

    assert_eq!(
        std::fs::read_to_string(&sentinel).unwrap_or_default(),
        "sentinel"
    );
    assert!(!skill_dir.join(SKILL_FILE_NAME).exists());
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(outside);
}

#[cfg(unix)]
#[test]
fn status_names_a_symlinked_skill_directory_instead_of_reading_through_it() {
    use std::os::unix::fs::symlink;

    let dir = temp_skills_dir("symlink-status");
    let outside = temp_skills_dir("symlink-status-outside");
    assert!(std::fs::create_dir_all(&dir).is_ok());
    assert!(std::fs::create_dir_all(&outside).is_ok());
    assert!(std::fs::write(outside.join(SKILL_FILE_NAME), "sentinel").is_ok());
    assert!(symlink(&outside, dir.join("agent-first-test")).is_ok());

    let opts = options(&dir, false);
    let report = run_skill_admin(&spec(), SkillAction::Status, &opts)
        .expect("status must report every target rather than fail outright");
    let SkillReport::Status { targets, .. } = report else {
        panic!("expected a status report");
    };
    let target = targets.first().expect("one target");
    assert!(!target.installed, "nothing may be read through the link");
    assert_eq!(target.violations[0].rule_id, "skill_outside_skills_dir");
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(outside);
}

#[test]
fn uninstall_reports_the_assets_it_removed_and_a_directory_the_user_kept() {
    let dir = temp_skills_dir("uninstall-report");
    let opts = options(&dir, false);
    assert!(run_skill_admin(&spec_with_assets(), SkillAction::Install, &opts).is_ok());
    // A file this tool did not install, in the directory it is about to
    // try to remove.
    let mine = dir.join("agent-first-test").join("notes.md");
    assert!(std::fs::write(&mine, "mine").is_ok());

    let report = run_skill_admin(&spec_with_assets(), SkillAction::Uninstall, &opts)
        .expect("uninstall must succeed");
    let SkillReport::Uninstall { targets, .. } = report else {
        panic!("expected an uninstall report");
    };
    let target = targets.first().expect("one target");
    assert!(target.removed);
    assert_eq!(
        target.assets_removed,
        vec![
            "references/guide.md".to_string(),
            "references/registry.json".to_string()
        ]
    );
    assert!(
        target.directory_retained,
        "a directory holding the user's own file survives, and the report says so"
    );
    assert_eq!(std::fs::read_to_string(&mine).unwrap_or_default(), "mine");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn install_leaves_a_users_own_reference_alone_without_force() {
    let dir = temp_skills_dir("unmanaged-asset");
    let opts = options(&dir, false);
    let skill_dir = dir.join("agent-first-test");
    let guide = skill_dir.join("references").join("guide.md");
    std::fs::create_dir_all(guide.parent().unwrap()).unwrap();
    std::fs::write(&guide, "my notes\n").unwrap();

    let err = run_skill_admin(&spec_with_assets(), SkillAction::Install, &opts)
        .expect_err("a file the user put there is not this tool's to replace");
    assert_eq!(refused(&err), [SkillRefusalReason::Unmanaged]);
    assert_eq!(std::fs::read_to_string(&guide).unwrap(), "my notes\n");
    assert!(!skill_dir.join(SKILL_FILE_NAME).exists());

    // Content identical to the bundle is already what install would write.
    std::fs::write(&guide, "# guide\n").unwrap();
    assert!(run_skill_admin(&spec_with_assets(), SkillAction::Install, &opts).is_ok());

    // Once a managed SKILL.md owns the directory, a changed asset is a
    // stale copy to refresh, not the user's file.
    std::fs::write(&guide, "older bundle\n").unwrap();
    assert!(run_skill_admin(&spec_with_assets(), SkillAction::Install, &opts).is_ok());
    assert_eq!(std::fs::read_to_string(&guide).unwrap(), "# guide\n");

    std::fs::remove_file(skill_dir.join(SKILL_FILE_NAME)).unwrap();
    std::fs::write(&guide, "my notes\n").unwrap();
    let forced = options(&dir, true);
    assert!(run_skill_admin(&spec_with_assets(), SkillAction::Install, &forced).is_ok());
    assert_eq!(std::fs::read_to_string(&guide).unwrap(), "# guide\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn install_refuses_a_directory_at_an_asset_path_before_writing_anything() {
    let dir = temp_skills_dir("asset-is-dir");
    let opts = options(&dir, true);
    let skill_dir = dir.join("agent-first-test");
    std::fs::create_dir_all(skill_dir.join("references").join("guide.md")).unwrap();

    let err = run_skill_admin(&spec_with_assets(), SkillAction::Install, &opts)
        .expect_err("a directory cannot be replaced by an asset file");
    assert_eq!(refused(&err), [SkillRefusalReason::NotRegular]);
    assert!(!skill_dir.join(SKILL_FILE_NAME).exists());
    let _ = std::fs::remove_dir_all(dir);
}

/// `SKILL.md` is the marker uninstall goes by, so it has to be the last
/// thing removed: a run that fails on an asset must leave a target the
/// next run still recognises and can finish.
#[cfg(unix)]
#[test]
fn an_uninstall_that_fails_partway_can_be_run_again() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_skills_dir("uninstall-retry");
    let opts = options(&dir, false);
    let skill_dir = dir.join("agent-first-test");
    let references = skill_dir.join("references");
    assert!(run_skill_admin(&spec_with_assets(), SkillAction::Install, &opts).is_ok());

    std::fs::set_permissions(&references, std::fs::Permissions::from_mode(0o555)).unwrap();
    let failed = run_skill_admin(&spec_with_assets(), SkillAction::Uninstall, &opts);
    std::fs::set_permissions(&references, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(failed.is_err());
    assert!(skill_dir.join(SKILL_FILE_NAME).is_file());

    assert!(run_skill_admin(&spec_with_assets(), SkillAction::Uninstall, &opts).is_ok());
    assert!(!references.join("guide.md").exists());
    assert!(!skill_dir.exists());
    let _ = std::fs::remove_dir_all(dir);
}

/// What a failed uninstall already deleted is gone, and its report says so,
/// wherever it stopped.
#[cfg(unix)]
#[test]
fn a_failed_uninstall_reports_the_assets_it_already_removed() {
    use std::os::unix::fs::PermissionsExt;
    const ASSETS: &[SkillAsset] = &[
        SkillAsset {
            path: "first/a.md",
            contents: "a",
        },
        SkillAsset {
            path: "second/b.md",
            contents: "b",
        },
    ];
    let spec = SkillSpec {
        assets: ASSETS,
        ..spec()
    };
    // Locked, a directory keeps its entries: `second` stops the run at an
    // asset, the skill directory itself at `SKILL.md`.
    for (locked, gone) in [
        ("second", vec!["first/a.md"]),
        ("", vec!["first/a.md", "second/b.md"]),
    ] {
        let dir = temp_skills_dir("uninstall-partial");
        let opts = options(&dir, false);
        let skill_dir = dir.join("agent-first-test");
        assert!(run_skill_admin(&spec, SkillAction::Install, &opts).is_ok());
        let locked = skill_dir.join(locked);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
        let failed = run_skill_admin(&spec, SkillAction::Uninstall, &opts);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();

        let report = failed.unwrap_err().partial_report.map(|report| *report);
        let Some(SkillReport::Uninstall {
            removed_any,
            targets,
            ..
        }) = report
        else {
            panic!("expected an uninstall report: {report:?}");
        };
        assert!(removed_any);
        assert!(!targets[0].removed);
        assert_eq!(targets[0].assets_removed, gone);
        for asset in ASSETS {
            assert_eq!(
                skill_dir.join(asset.path).exists(),
                !gone.contains(&asset.path)
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn uninstall_reports_a_bundled_asset_it_could_not_remove() {
    let dir = temp_skills_dir("uninstall-stuck-asset");
    let opts = options(&dir, false);
    assert!(run_skill_admin(&spec_with_assets(), SkillAction::Install, &opts).is_ok());
    // A directory where a managed file belongs: `remove_file` cannot take
    // it, and the old code reported the target removed anyway.
    let asset = dir
        .join("agent-first-test")
        .join("references")
        .join("guide.md");
    assert!(std::fs::remove_file(&asset).is_ok());
    assert!(std::fs::create_dir(&asset).is_ok());
    assert!(std::fs::write(asset.join("kept.md"), "kept").is_ok());

    let err = run_skill_admin(&spec_with_assets(), SkillAction::Uninstall, &opts)
        .expect_err("a managed asset that cannot be removed is not a clean uninstall");
    // The spec spells a bundled asset with `/` because that is one fixed
    // name for every platform; the message names the file the operator has
    // to go and look at, which is spelled the local way.
    let named = Path::new("references").join("guide.md");
    assert!(
        err.message.contains(&named.display().to_string()),
        "unexpected message: {}",
        err.message
    );
    assert!(
        asset.join("kept.md").exists(),
        "the user's file must survive the refusal"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn force_uninstall_removes_symlink_without_following() {
    use std::os::unix::fs::symlink;

    let dir = temp_skills_dir("symlink-uninstall");
    let force_opts = options(&dir, true);
    let skill_dir = dir.join("agent-first-test");
    let skill_path = skill_dir.join(SKILL_FILE_NAME);
    let external = dir.join("external.md");
    assert!(std::fs::create_dir_all(&skill_dir).is_ok());
    assert!(std::fs::write(&external, "external").is_ok());
    assert!(symlink(&external, &skill_path).is_ok());

    assert!(run_skill_admin(&spec(), SkillAction::Uninstall, &force_opts).is_ok());
    assert!(!skill_path.exists());
    assert_eq!(
        std::fs::read_to_string(&external).unwrap_or_default(),
        "external"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn serializes_to_protocol_shape() {
    let dir = temp_skills_dir("serialize");
    let opts = options(&dir, false);
    if let Ok(report) = run_skill_admin(&spec(), SkillAction::Install, &opts) {
        let value = serde_json::to_value(&report).unwrap_or(serde_json::Value::Null);
        assert_eq!(value["code"], "skill_install");
        assert_eq!(value["installed"], true);
        assert_eq!(value["targets"][0]["scope"], serde_json::Value::Null);
        assert_eq!(value["targets"][0]["current"], true);
        assert_eq!(
            value["targets"][0]["skill_dir"],
            serde_json::json!(dir.join("agent-first-test").to_string_lossy().to_string())
        );
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn personal_folders_sit_under_an_absolute_home() -> Result<(), SkillError> {
    // An absolute path on every platform: `/h` is not absolute on Windows.
    let home = std::env::temp_dir().join("h");
    assert_eq!(
        personal_skills_dirs(&home),
        [
            home.join(".agents/skills"),
            home.join(".claude/skills"),
            home.join(".gemini/config/skills"),
        ]
    );
    for unusable in ["", "relative"] {
        let fallback = resolve_home(|name| {
            Some(if name == "HOME" {
                unusable.into()
            } else {
                home.clone().into()
            })
        })?;
        assert_eq!(fallback, home);
        assert!(matches!(
            resolve_home(|_| Some(unusable.into())),
            Err(SkillError {
                kind: SkillErrorKind::HomeNotFound,
                ..
            })
        ));
    }
    Ok(())
}

#[test]
fn personal_install_writes_every_standard_folder_and_refuses_unmanaged()
-> Result<(), Box<dyn std::error::Error>> {
    let home = tempfile::tempdir()?;
    let spec = spec();
    let run = |action| {
        let options = SkillOptions {
            location: SkillLocation::Standard(SkillScope::Personal),
            force: false,
        };
        run_with_resolver(&spec, action, &options, |_| {
            Ok(personal_skills_dirs(home.path()))
        })
    };
    let report = run(SkillAction::Install)?;
    assert!(matches!(report, SkillReport::Install { targets, .. }
        if targets.len() == 3
            && targets.iter().all(|target| target.status.skill_path.is_file()
                && target.status.scope == Some(SkillScope::Personal))));
    assert!(matches!(
        run(SkillAction::Status)?,
        SkillReport::Status {
            current_all: true,
            ..
        }
    ));

    let claude = home
        .path()
        .join(".claude/skills")
        .join(spec.name)
        .join(SKILL_FILE_NAME);
    std::fs::write(&claude, "manual")?;
    let result = run(SkillAction::Install);
    assert!(matches!(
        result,
        Err(SkillError {
            kind: SkillErrorKind::Refused(_),
            partial_report: Some(_),
            ..
        })
    ));
    assert_eq!(std::fs::read_to_string(claude)?, "manual");
    Ok(())
}

#[test]
fn workspace_standard_resolves_each_shared_folder_once() -> Result<(), SkillError> {
    let cwd = std::env::current_dir().map_err(|e| SkillError::io("resolve", Path::new("."), e))?;
    let targets = resolve_targets(
        &spec(),
        &SkillLocation::Standard(SkillScope::Workspace),
        standard_skills_dirs,
    )?;
    assert_eq!(
        targets
            .iter()
            .map(|target| target.skills_dir.clone())
            .collect::<Vec<_>>(),
        [cwd.join(".agents/skills"), cwd.join(".claude/skills")]
    );
    assert!(
        targets
            .iter()
            .all(|target| target.scope == Some(SkillScope::Workspace))
    );
    Ok(())
}

#[test]
fn an_explicit_directory_is_one_target_without_scope() -> Result<(), SkillError> {
    let targets = resolve_targets(
        &spec(),
        &SkillLocation::Directory("/tmp/qwen/skills".into()),
        |_| {
            Err(SkillError::new(
                SkillErrorKind::Usage,
                "unused".into(),
                None,
            ))
        },
    )?;
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].scope, None);
    assert_eq!(targets[0].skills_dir, Path::new("/tmp/qwen/skills"));
    assert!(matches!(
        resolve_targets(&spec(), &SkillLocation::Directory(PathBuf::new()), |_| Ok(
            Vec::new()
        )),
        Err(SkillError {
            kind: SkillErrorKind::Usage,
            ..
        })
    ));
    Ok(())
}
