mod arguments;
#[cfg(feature = "file")]
mod batch;
mod command;
mod document;
mod emit;
mod events;
#[cfg(feature = "file")]
mod file;
mod input;
mod item;
mod lint;
mod names;
mod output;
mod predicate;
mod process;
mod registry;
mod render;
mod resolve;
mod shell;
#[cfg(feature = "skill")]
mod skill;
#[cfg(feature = "slug")]
mod slug;
mod step;
mod text;
mod validate;

use agent_first_data::cli::CliMain;
use std::process::ExitCode;

fn main() -> ExitCode {
    CliMain::new(registry::build(), |_| command::action_handlers())
        .run(std::env::args_os(), command::execute)
}
