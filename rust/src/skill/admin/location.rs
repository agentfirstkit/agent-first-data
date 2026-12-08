use super::{SkillError, SkillErrorKind, SkillLocation, SkillScope, SkillSpec};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub(super) const SKILL_FILE_NAME: &str = "SKILL.md";

pub(super) struct SkillTarget {
    pub(super) scope: Option<SkillScope>,
    pub(super) skills_dir: PathBuf,
    pub(super) skill_dir: PathBuf,
    pub(super) skill_path: PathBuf,
}

pub(super) fn resolve_targets(
    spec: &SkillSpec,
    location: &SkillLocation,
    standard_dirs: impl Fn(SkillScope) -> Result<Vec<PathBuf>, SkillError>,
) -> Result<Vec<SkillTarget>, SkillError> {
    Ok(match location {
        SkillLocation::Standard(scope) => standard_dirs(*scope)?
            .into_iter()
            .map(|dir| SkillTarget::new(spec, dir, Some(*scope)))
            .collect(),
        SkillLocation::Directory(dir) => vec![SkillTarget::new(spec, expand_tilde(dir)?, None)],
    })
}

impl SkillTarget {
    fn new(spec: &SkillSpec, skills_dir: PathBuf, scope: Option<SkillScope>) -> Self {
        let skill_dir = skills_dir.join(spec.name);
        let skill_path = skill_dir.join(SKILL_FILE_NAME);
        Self {
            scope,
            skills_dir,
            skill_dir,
            skill_path,
        }
    }
}

/// The shared folders, relative to the home directory or workspace, that the
/// standard location covers in both scopes.
const SHARED_SKILL_FOLDERS: [&str; 2] = [".agents/skills", ".claude/skills"];

/// A personal-only standard folder: the agent that reads it reads no shared
/// personal folder, while in a workspace it reads `.agents/skills`.
const PERSONAL_ONLY_SKILL_FOLDER: &str = ".gemini/config/skills";

pub(super) fn standard_skills_dirs(scope: SkillScope) -> Result<Vec<PathBuf>, SkillError> {
    match scope {
        SkillScope::Personal => personal_skills_dirs(
            &std::env::vars_os()
                .filter_map(|(key, value)| {
                    Some((key.into_string().ok()?, value.into_string().ok()?))
                })
                .collect(),
        ),
        SkillScope::Workspace => {
            let cwd = std::env::current_dir()
                .map_err(|e| SkillError::io("resolve current directory", e))?;
            Ok(SHARED_SKILL_FOLDERS
                .iter()
                .map(|folder| cwd.join(folder))
                .collect())
        }
    }
}

pub(super) fn personal_skills_dirs(
    env: &BTreeMap<String, String>,
) -> Result<Vec<PathBuf>, SkillError> {
    let home = resolve_home(|name| {
        env.get(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    })?;
    Ok(SHARED_SKILL_FOLDERS
        .iter()
        .chain([&PERSONAL_ONLY_SKILL_FOLDER])
        .map(|folder| home.join(folder))
        .collect())
}

/// An environment variable naming a directory, ignored when empty or
/// relative: either would put a personal skill under the current directory.
fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

fn home_dir() -> Result<PathBuf, SkillError> {
    resolve_home(env_dir)
}

fn resolve_home(env_dir: impl Fn(&str) -> Option<PathBuf>) -> Result<PathBuf, SkillError> {
    env_dir("HOME")
        .or_else(|| env_dir("USERPROFILE"))
        .ok_or_else(|| {
            SkillError::new(
                SkillErrorKind::Usage,
                "cannot determine home directory".to_string(),
                Some("pass --skills-dir explicitly".to_string()),
            )
        })
}

fn expand_tilde(input: &str) -> Result<PathBuf, SkillError> {
    if input.is_empty() {
        return Err(SkillError::new(
            SkillErrorKind::Usage,
            "--skills-dir requires a non-empty path".to_string(),
            None,
        ));
    }
    if input == "~" {
        return home_dir();
    }
    if let Some(rest) = input.strip_prefix("~/") {
        return Ok(home_dir()?.join(rest));
    }
    Ok(PathBuf::from(input))
}
