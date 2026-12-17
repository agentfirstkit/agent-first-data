mod advisories;
mod arguments;
mod command;
mod document;
mod guard;
mod input;
mod item;
mod lint;
#[path = "../../rust/src/lint_input.rs"]
mod lint_input;
mod output;
mod registry;
mod render;
#[cfg(feature = "skill")]
mod skill;
#[cfg(feature = "slug")]
mod slug;
#[path = "../../rust/src/suffix.rs"]
mod suffix;
mod validate;

use agent_first_data::CliMain;
use std::process::ExitCode;

fn main() -> ExitCode {
    CliMain::new(registry::build(), |_| command::action_handlers())
        .run(std::env::args_os(), command::execute)
}
