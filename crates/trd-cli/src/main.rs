mod cli;
mod commands;
mod ctx;
mod output;

use std::process::ExitCode;

use clap::Parser;
use clap::error::ErrorKind;
use trd_api::{ErrorBody, ErrorCode};

fn main() -> ExitCode {
    let json_requested = std::env::args().any(|a| a == "--json");
    let cli = match cli::Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            let informational =
                matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion);
            if informational || !json_requested {
                e.exit();
            }
            let message = e
                .to_string()
                .lines()
                .next()
                .unwrap_or("invalid usage")
                .trim_start_matches("error: ")
                .to_string();
            output::print_error(
                &ErrorBody::new(ErrorCode::Usage, message).with_hint("run `trd --help`"),
                true,
            );
            return ExitCode::from(ErrorCode::Usage.exit_code());
        }
    };
    let json = cli.json;
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            output::print_error(
                &ErrorBody::internal(format!("cannot start the async runtime: {e}")),
                json,
            );
            return ExitCode::from(1);
        }
    };
    match runtime.block_on(commands::dispatch(cli)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(body) => {
            output::print_error(&body, json);
            ExitCode::from(body.code.exit_code())
        }
    }
}
