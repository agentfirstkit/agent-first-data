use crate::output::{about, build_error_event, file_error, source_error};
use agent_first_data::cli::{ProcessEmitter, ValueSource};
use agent_first_data::file::{FileError, SymlinkPolicy, Unsupported, read_capped_file};
use agent_first_data::{ErrorBuilder, json_error};
use serde_json::json;
use std::path::Path;

/// The skill `afdata skill install` ships.
#[cfg(feature = "skill-admin")]
pub(super) const BUNDLED_SKILL: agent_first_data::skill::SkillSpec =
    agent_first_data::skill::SkillSpec {
        name: "agent-first-data",
        source: include_str!("../../skills/agent-first-data/SKILL.md"),
        title: "Agent-First Data",
        marker_slug: "afdata",
        // SKILL.md points agents at these bundled references, so they must install
        // alongside it. Keep this list in step with skills/agent-first-data/references/
        // — the package smoke installs to a temp dir and asserts the whole tree lands.
        assets: &[
            agent_first_data::skill::SkillAsset {
                path: "references/workflows.md",
                contents: include_str!("../../skills/agent-first-data/references/workflows.md"),
            },
            agent_first_data::skill::SkillAsset {
                path: "references/guarded.md",
                contents: include_str!("../../skills/agent-first-data/references/guarded.md"),
            },
            agent_first_data::skill::SkillAsset {
                path: "references/bash.md",
                contents: include_str!("../../skills/agent-first-data/references/bash.md"),
            },
            agent_first_data::skill::SkillAsset {
                path: "references/cli-protocol.md",
                contents: include_str!("../../skills/agent-first-data/references/cli-protocol.md"),
            },
            agent_first_data::skill::SkillAsset {
                path: "references/documents.md",
                contents: include_str!("../../skills/agent-first-data/references/documents.md"),
            },
            agent_first_data::skill::SkillAsset {
                path: "references/naming-output.md",
                contents: include_str!("../../skills/agent-first-data/references/naming-output.md"),
            },
            agent_first_data::skill::SkillAsset {
                path: "references/slug-character-table-v1.json",
                contents: include_str!(
                    "../../skills/agent-first-data/references/slug-character-table-v1.json"
                ),
            },
            agent_first_data::skill::SkillAsset {
                path: "references/suffix-registry-v2.json",
                contents: include_str!(
                    "../../skills/agent-first-data/references/suffix-registry-v2.json"
                ),
            },
            agent_first_data::skill::SkillAsset {
                path: "references/protocol-v1-event.schema.json",
                contents: include_str!(
                    "../../skills/agent-first-data/references/protocol-v1-event.schema.json"
                ),
            },
            agent_first_data::skill::SkillAsset {
                path: "references/cli-help-v4.schema.json",
                contents: include_str!(
                    "../../skills/agent-first-data/references/cli-help-v4.schema.json"
                ),
            },
            agent_first_data::skill::SkillAsset {
                path: "references/plan-v1.schema.json",
                contents: include_str!(
                    "../../skills/agent-first-data/references/plan-v1.schema.json"
                ),
            },
            agent_first_data::skill::SkillAsset {
                path: "references/cli-spec-v3.schema.json",
                contents: include_str!(
                    "../../skills/agent-first-data/references/cli-spec-v3.schema.json"
                ),
            },
        ],
    };
#[cfg(feature = "skill")]
pub(super) fn run_skill_validate(input: &Path, max_bytes: u64, emitter: &mut ProcessEmitter) -> u8 {
    let (text, expected_name, source) = match read_skill_input(input, max_bytes) {
        Ok(value) => value,
        Err(builder) => return emitter.finish(build_error_event(*builder), 1),
    };
    let validation = match expected_name.as_deref() {
        Some(name) => agent_first_data::skill::validate_skill_named(&text, name),
        None => agent_first_data::skill::validate_skill(&text),
    };
    let metadata = match validation {
        Ok(metadata) => metadata,
        Err(violations) => {
            let error = json_error("skill_invalid", "SKILL.md front matter is not valid")
                .field("violations", json!(violations))
                .hint("make SKILL.md front matter conform to the Agent Skills specification")
                .retryable(false);
            // INPUT may be a directory, so the file judged is worth naming.
            let event = build_error_event(about(error, Some(&source)));
            return emitter.finish(event, 1);
        }
    };
    let mut result = json!({
        "code": "skill_valid",
        "name": metadata.name,
        "description": metadata.description,
        "license": metadata.license,
        "compatibility": metadata.compatibility,
        "metadata": metadata.metadata,
        "allowed_tools": metadata.allowed_tools,
        "extensions": metadata.extensions,
    });
    let (name, value) = source.event_field();
    result[name] = value.into();
    emitter.finish_result(result)
}

#[cfg(feature = "skill")]
fn read_skill_input(
    input: &Path,
    max_bytes: u64,
) -> Result<(String, Option<String>, ValueSource), Box<ErrorBuilder>> {
    if input == Path::new("-") {
        return ValueSource::Stdin
            .read_capped("input", max_bytes)
            .map(|text| (text, None, ValueSource::Stdin))
            .map_err(|error| Box::new(source_error(&error)));
    }
    let failed = |error: FileError| Box::new(file_error(&error));
    let input_metadata =
        std::fs::symlink_metadata(input).map_err(|error| failed(inspecting(input, error)))?;
    if input_metadata.file_type().is_symlink() {
        return Err(failed(FileError::Unsupported {
            path: input.to_path_buf(),
            reason: Unsupported::Symlink,
        }));
    }

    let (skill_path, expected_name) = if input_metadata.is_dir() {
        let name = path_file_name(input).map_err(failed)?;
        (input.join("SKILL.md"), Some(name))
    } else {
        let expected_name = if input.file_name().and_then(|name| name.to_str()) == Some("SKILL.md")
        {
            input
                .parent()
                .map(path_file_name)
                .transpose()
                .map_err(failed)?
        } else {
            None
        };
        (input.to_path_buf(), expected_name)
    };

    let text = read_capped_file(&skill_path, max_bytes, SymlinkPolicy::NoFollow).map_err(failed)?;
    Ok((text, expected_name, ValueSource::File(skill_path)))
}

#[cfg(feature = "skill")]
fn inspecting(path: &Path, source: std::io::Error) -> FileError {
    FileError::Io {
        action: "inspect",
        path: path.to_path_buf(),
        source,
    }
}

#[cfg(feature = "skill")]
fn path_file_name(path: &Path) -> Result<String, FileError> {
    let resolved;
    let path = if path.file_name().is_some() {
        path
    } else {
        resolved = std::fs::canonicalize(if path.as_os_str().is_empty() {
            Path::new(".")
        } else {
            path
        })
        .map_err(|error| inspecting(path, error))?;
        &resolved
    };
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_string)
        .ok_or_else(|| {
            let unnamed = std::io::Error::other("it has no UTF-8 directory name");
            inspecting(path, unnamed)
        })
}
#[cfg(all(test, feature = "skill"))]
mod skill_tests {
    use super::*;

    #[test]
    fn parses_and_validates_skill_directory() {
        let cli = crate::registry::build().unwrap();
        let parsed = cli
            .resolve_from(["afdata", "skill", "validate", "skills/agent-first-data"])
            .unwrap();
        let agent_first_data::cli::CliOutcome::Run(invocation) = parsed else {
            panic!("expected a resolved skill validation");
        };
        assert_eq!(invocation.action_id(), "skill_validate");
        assert_eq!(invocation.text("input").unwrap(), "skills/agent-first-data");

        let loaded = read_skill_input(Path::new("skills/agent-first-data"), 1024 * 1024);
        assert!(matches!(
            loaded,
            Ok((text, Some(expected_name), _))
                if expected_name == "agent-first-data"
                    && agent_first_data::skill::validate_skill_named(&text, &expected_name).is_ok()
        ));
    }

    #[cfg(feature = "skill-admin")]
    #[test]
    fn resolves_registered_skill_admin_combination() {
        let cli = crate::registry::build().unwrap();
        let parsed = cli
            .resolve_from(["afdata", "skill", "status", "--scope", "workspace"])
            .unwrap();
        let agent_first_data::cli::CliOutcome::Run(invocation) = parsed else {
            panic!("expected a resolved skill status");
        };
        assert_eq!(invocation.combination_id(), "skill-status-standard");
        assert_eq!(invocation.action_id(), "skill_status");
        assert_eq!(invocation.text("scope").unwrap(), "workspace");
    }

    #[cfg(feature = "skill-admin")]
    #[test]
    fn admin_subcommands_reject_a_validate_only_input_path() {
        let cli = crate::registry::build().unwrap();
        let parsed = cli.resolve_from(["afdata", "skill", "status", "some/path"]);
        assert!(parsed.is_err());
    }
}
