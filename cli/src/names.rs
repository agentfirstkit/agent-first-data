//! What a caller says about names it did not choose.
//!
//! Names decide what is redacted and what `lint` expects of a value. A document
//! may use some that say too little (`--secret-name`, `--url-name`) or that
//! declare nothing under this convention at all (`--foreign-at`). Every command
//! that reads names takes the same three, and they mean what the methods of
//! those names on [`agent_first_data::Names`] mean.

use crate::arguments::repeated_strings;
use crate::document::checked_path;
use agent_first_data::Redactor;
use agent_first_data::cli::{ArgSpec, CliStop, CommandSpec, ResolvedInvocation};
use agent_first_data::document::join_path;
use agent_first_data::lint::LintOptions;

/// The argument ids, for a combination's optional arguments.
pub(crate) const NAMING: [&str; 3] = ["secret_name", "url_name", "foreign_at"];

pub(crate) fn with_naming(command: CommandSpec) -> CommandSpec {
    command
        .arg(
            ArgSpec::option("--secret-name", "FIELD")
                .repeatable()
                .about("Extra exact field name to protect"),
        )
        .arg(
            ArgSpec::option("--url-name", "FIELD")
                .repeatable()
                .about("Extra exact field name whose strings are URLs that may carry credentials"),
        )
        .arg(ArgSpec::option("--foreign-at", "PATH").repeatable().about(
            "Where data with names of its own begins, such as query rows or schema properties: \
             no name below declares anything here; - stands for every element of an array",
        ))
}

#[derive(Default)]
pub(crate) struct Names {
    secret: Vec<String>,
    url: Vec<String>,
    /// Checked paths, counted from the caller's own value.
    foreign: Vec<String>,
}

impl Names {
    /// The declarations of a command that takes them, or none.
    pub(crate) fn from_invocation(invocation: &ResolvedInvocation) -> Result<Self, CliStop> {
        if !invocation.declares("secret_name") {
            return Ok(Self::default());
        }
        Ok(Self {
            secret: repeated_strings(invocation, "secret_name")?,
            url: repeated_strings(invocation, "url_name")?,
            foreign: repeated_strings(invocation, "foreign_at")?
                .iter()
                .map(|path| checked_path("--foreign-at", path))
                .collect::<Result<_, _>>()?,
        })
    }

    pub(crate) fn redactor(&self) -> Redactor {
        self.redactor_below(&[])
    }

    /// The redactor for a value that `prefix` leads to: `--foreign-at` counts
    /// from the caller's own value, not from the envelope around it.
    pub(crate) fn redactor_below(&self, prefix: &[&str]) -> Redactor {
        Redactor::new().names(self.below(&join_path(prefix)))
    }

    pub(crate) fn lint_options(&self) -> LintOptions {
        LintOptions::new().names(self.below(""))
    }

    /// The declarations as the library takes them, for a value at `prefix`.
    fn below(&self, prefix: &str) -> agent_first_data::Names {
        let names = agent_first_data::Names::new()
            .secret_names(self.secret.iter().cloned())
            .url_names(self.url.iter().cloned());
        self.foreign.iter().fold(names, |names, path| {
            // The paths are checked, and a region left unmarked is protected.
            names
                .clone()
                .foreign_at_path(&format!("{prefix}{path}"))
                .unwrap_or(names)
        })
    }
}
