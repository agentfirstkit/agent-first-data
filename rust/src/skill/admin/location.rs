use super::{SkillError, SkillErrorKind, SkillLocation, SkillScope, SkillSpec};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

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
        SkillLocation::Directory(dir) if dir.as_os_str().is_empty() => {
            return Err(SkillError::new(
                SkillErrorKind::Usage,
                "the skills directory must not be empty".to_string(),
                None,
            ));
        }
        SkillLocation::Directory(dir) => vec![SkillTarget::new(spec, dir.clone(), None)],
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
        SkillScope::Personal => Ok(personal_skills_dirs(&home_dir()?)),
        SkillScope::Workspace => {
            let cwd = std::env::current_dir()
                .map_err(|e| SkillError::io("resolve", Path::new("."), e))?;
            Ok(SHARED_SKILL_FOLDERS
                .iter()
                .map(|folder| cwd.join(folder))
                .collect())
        }
    }
}

pub(super) fn personal_skills_dirs(home: &Path) -> Vec<PathBuf> {
    SHARED_SKILL_FOLDERS
        .iter()
        .chain([&PERSONAL_ONLY_SKILL_FOLDER])
        .map(|folder| home.join(folder))
        .collect()
}

fn home_dir() -> Result<PathBuf, SkillError> {
    resolve_home(|name| std::env::var_os(name))
}

/// The home directory the environment names. An empty or relative one is
/// ignored: it would put a personal skill under the current directory.
pub(super) fn resolve_home(
    variable: impl Fn(&str) -> Option<OsString>,
) -> Result<PathBuf, SkillError> {
    ["HOME", "USERPROFILE"]
        .into_iter()
        .filter_map(|name| variable(name).map(PathBuf::from))
        .find(|path| path.is_absolute())
        .ok_or_else(|| {
            SkillError::new(
                SkillErrorKind::HomeNotFound,
                "cannot determine home directory".to_string(),
                None,
            )
        })
}
