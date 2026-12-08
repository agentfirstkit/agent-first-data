use crate::input::{read_cli_file, read_input_or_stdin};
use crate::output::{build_error_event, document_error_builder};
use agent_first_data::document::{DocumentError, SymlinkPolicy};
use agent_first_data::{ErrorBuilder, ProcessEmitter, json_error, json_result};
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
                path: "references/suffix-registry-v1.json",
                contents: include_str!(
                    "../../skills/agent-first-data/references/suffix-registry-v1.json"
                ),
            },
            agent_first_data::skill::SkillAsset {
                path: "references/protocol-v1-event.schema.json",
                contents: include_str!(
                    "../../skills/agent-first-data/references/protocol-v1-event.schema.json"
                ),
            },
            agent_first_data::skill::SkillAsset {
                path: "references/cli-help-v2.schema.json",
                contents: include_str!(
                    "../../skills/agent-first-data/references/cli-help-v2.schema.json"
                ),
            },
            agent_first_data::skill::SkillAsset {
                path: "references/cli-spec-v1.schema.json",
                contents: include_str!(
                    "../../skills/agent-first-data/references/cli-spec-v1.schema.json"
                ),
            },
        ],
    };
#[cfg(feature = "skill")]
pub(super) fn run_skill_validate(input: &Path, max_bytes: u64, emitter: &mut ProcessEmitter) -> u8 {
    let (text, expected_name, display_path) = match read_skill_input(input, max_bytes) {
        Ok(value) => value,
        Err(builder) => return emitter.finish(build_error_event(*builder), 1),
    };
    let validation = match expected_name.as_deref() {
        Some(name) => agent_first_data::skill::validate_skill_named(&text, name),
        None => agent_first_data::skill::validate_skill(&text),
    };
    let metadata = match validation {
        Ok(metadata) => metadata,
        Err(error) => {
            let event = build_error_event(
                json_error("skill_invalid", error.message())
                    .hint("make SKILL.md front matter conform to the Agent Skills specification"),
            );
            return emitter.finish(event, 1);
        }
    };
    let event = json_result(json!({
        "code": "skill_valid",
        "path": display_path,
        "name": metadata.name,
        "description": metadata.description,
        "license": metadata.license,
        "compatibility": metadata.compatibility,
        "metadata": metadata.metadata,
        "allowed_tools": metadata.allowed_tools,
        "disable_model_invocation": metadata.disable_model_invocation,
        "user_invocable": metadata.user_invocable,
    }))
    .build();
    emitter.finish(event, 0)
}

#[cfg(feature = "skill")]
fn read_skill_input(
    input: &Path,
    max_bytes: u64,
) -> Result<(String, Option<String>, String), Box<ErrorBuilder>> {
    if input == Path::new("-") {
        return read_input_or_stdin(input, max_bytes)
            .map(|text| (text, None, "<stdin>".to_string()));
    }
    let read_failed = |detail| Box::new(document_error_builder(&DocumentError::IoError { detail }));
    let input_metadata = std::fs::symlink_metadata(input)
        .map_err(|error| read_failed(format!("failed to inspect {}: {error}", input.display())))?;
    if input_metadata.file_type().is_symlink() {
        return Err(read_failed(format!(
            "refusing to validate symlinked skill input at {}",
            input.display()
        )));
    }

    let (skill_path, expected_name) = if input_metadata.is_dir() {
        let name = path_file_name(input).map_err(read_failed)?;
        (input.join("SKILL.md"), Some(name))
    } else if input_metadata.is_file() {
        let expected_name = if input.file_name().and_then(|name| name.to_str()) == Some("SKILL.md")
        {
            input
                .parent()
                .map(path_file_name)
                .transpose()
                .map_err(read_failed)?
        } else {
            None
        };
        (input.to_path_buf(), expected_name)
    } else {
        return Err(read_failed(format!(
            "skill input is not a regular file or directory: {}",
            input.display()
        )));
    };

    let text = read_cli_file(&skill_path, max_bytes, SymlinkPolicy::NoFollow)?;
    Ok((text, expected_name, skill_path.display().to_string()))
}

#[cfg(feature = "skill")]
fn path_file_name(path: &Path) -> Result<String, String> {
    let resolved;
    let path = if path.file_name().is_some() {
        path
    } else {
        resolved = std::fs::canonicalize(if path.as_os_str().is_empty() {
            Path::new(".")
        } else {
            path
        })
        .map_err(|error| format!("failed to resolve directory {}: {error}", path.display()))?;
        &resolved
    };
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_string)
        .ok_or_else(|| format!("path has no UTF-8 directory name: {}", path.display()))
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
        let agent_first_data::CliOutcome::Run(invocation) = parsed else {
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
        let agent_first_data::CliOutcome::Run(invocation) = parsed else {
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
