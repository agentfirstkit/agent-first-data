//! Agent Skill metadata validation, installation, and CLI integration.

#[cfg(feature = "skill-admin")]
mod admin;
#[cfg(all(feature = "cli", feature = "skill-admin"))]
mod cli;
mod validation;

#[cfg(feature = "skill-admin")]
pub use admin::{
    SkillAction, SkillAsset, SkillError, SkillErrorKind, SkillInstallStatus, SkillLocation,
    SkillOptions, SkillRefusal, SkillRefusalReason, SkillReport, SkillScope, SkillSpec,
    SkillTargetStatus, SkillUninstallStatus, run_skill_admin,
};
#[cfg(all(feature = "cli", feature = "skill-admin"))]
pub use cli::{SKILL_CLI_ACTIONS, SkillCliOutcome, SkillCliRequest, skill_cli_commands};
pub use validation::{SkillMetadata, validate_skill, validate_skill_named};
