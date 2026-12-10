use clap::Parser;
use pk_cli_core::output;

use meta::cli::Cli;
use meta::commands;

fn main() {
    let cli = Cli::parse();
    if let Err(e) = commands::run(&cli) {
        std::process::exit(output::fail(&e, cli.common.json));
    }
}
