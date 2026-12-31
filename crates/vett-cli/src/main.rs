macro_rules! out {
    ($($arg:tt)*) => {
        $crate::output::emit(&format!($($arg)*))
    };
}

mod build_info;
mod cli;
mod commands;
mod ctx;
mod first_party;
mod output;
mod review_fmt;
mod style;
mod version;

use std::io::IsTerminal;
use std::process::ExitCode;

use clap::error::ErrorKind;
use clap::{CommandFactory, Parser};
use vett_api::{ErrorBody, ErrorCode};

fn main() -> ExitCode {
    // args_os: a non-UTF-8 argument must become a usage error below, not a panic here.
    let json_requested = std::env::args_os().any(|a| a == "--json");
    let cli = match cli::Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            if !json_requested {
                e.exit();
            }
            let (doc, code) = json_clap_outcome(&e);
            out!("{doc}");
            return ExitCode::from(code);
        }
    };
    let json = cli.json;
    let command = match cli.command {
        Some(command) => command,
        // Bare `vett`: the TUI for a person at a terminal, else what it always did.
        None if !json && std::io::stdin().is_terminal() && std::io::stdout().is_terminal() => {
            cli::Command::Tui
        }
        None => {
            let e = missing_subcommand();
            if !json {
                e.exit();
            }
            let (doc, code) = json_clap_outcome(&e);
            out!("{doc}");
            return ExitCode::from(code);
        }
    };
    // Needs no daemon and no runtime.
    if let cli::Command::Completions { shell } = command {
        let mut script = Vec::new();
        clap_complete::generate(shell, &mut cli::Cli::command(), "vett", &mut script);
        // A closed pipe (`| head`) is not an error worth a panic.
        let _ = std::io::Write::write_all(&mut std::io::stdout(), &script);
        return ExitCode::SUCCESS;
    }
    if let cli::Command::WorkflowStep { dir } = &command {
        return match vett_daemon::steps::run_step(dir) {
            Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
            Err(e) => {
                eprintln!("error: cannot run the step: {e:#}");
                ExitCode::from(1)
            }
        };
    }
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
    match runtime.block_on(commands::dispatch(json, command)) {
        Ok(()) => ExitCode::from(output::exit_code()),
        Err(body) => {
            output::print_error(&body, json);
            ExitCode::from(body.code.exit_code())
        }
    }
}

/// clap's own "requires a subcommand" error, as bare `vett` gave before it could open the TUI.
fn missing_subcommand() -> clap::Error {
    cli::Cli::command()
        .subcommand_required(true)
        .try_get_matches_from(std::env::args_os())
        .err()
        .unwrap_or_else(|| {
            cli::Cli::command().error(
                clap::error::ErrorKind::MissingSubcommand,
                "'vett' requires a subcommand but one was not provided",
            )
        })
}

/// The single JSON document and exit code for a clap error under `--json`.
fn json_clap_outcome(e: &clap::Error) -> (String, u8) {
    let render =
        |v: &serde_json::Value| serde_json::to_string_pretty(v).expect("output serializes");
    match e.kind() {
        ErrorKind::DisplayHelp => (render(&serde_json::json!({ "help": e.to_string() })), 0),
        ErrorKind::DisplayVersion => (
            render(&serde_json::json!({ "version": e.to_string().trim() })),
            0,
        ),
        _ => {
            let text = e.to_string();
            let message = text
                .lines()
                .next()
                .unwrap_or("invalid usage")
                .trim_start_matches("error: ");
            let body = ErrorBody::new(ErrorCode::Usage, message).with_hint("run `vett --help`");
            (
                serde_json::to_string_pretty(&vett_api::ErrorEnvelope { error: body })
                    .expect("output serializes"),
                ErrorCode::Usage.exit_code(),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::json_clap_outcome;

    fn outcome(args: &[&str]) -> (serde_json::Value, u8) {
        let e = crate::cli::Cli::try_parse_from(args).unwrap_err();
        let (doc, code) = json_clap_outcome(&e);
        (serde_json::from_str(&doc).unwrap(), code)
    }

    #[test]
    fn json_help_is_one_document() {
        let (v, code) = outcome(&["vett", "--json", "--help"]);
        assert_eq!(code, 0);
        assert!(v["help"].as_str().unwrap().contains("Usage"));
    }

    #[test]
    fn json_version_is_one_document() {
        let (v, code) = outcome(&["vett", "--json", "--version"]);
        assert_eq!(code, 0);
        assert!(v["version"].as_str().unwrap().starts_with("vett "));
    }

    #[test]
    fn json_usage_error_is_enveloped() {
        let (v, code) = outcome(&["vett", "--json", "list", "frobs"]);
        assert_eq!(code, 2);
        assert_eq!(v["error"]["code"], "usage");
    }
}
