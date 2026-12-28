//! `foxycat-terminal` entry point (`SPEC-TERM-001` FR-TERM-001/002/012).

use std::process::ExitCode;

use foxycat_terminal::app::run_terminal;
use foxycat_terminal::cli::{CliAction, USAGE, parse_args};
use foxycat_terminal::locale::current_locale;
use foxycat_terminal::pane::exec_login_shell;

fn init_logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();
}

fn main() -> ExitCode {
    init_logging();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let action = match parse_args(&args) {
        Ok(action) => action,
        Err(message) => {
            eprintln!("foxycat-terminal: {message}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match action {
        CliAction::Help => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        CliAction::Version => {
            println!("foxycat-terminal {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        CliAction::InternalLoginExec { shell, argv0 } => {
            let error = exec_login_shell(&shell, &argv0);
            eprintln!("foxycat-terminal: failed to execute {shell}: {error}");
            ExitCode::from(127)
        }
        CliAction::Run(launch) => match run_terminal(current_locale(), launch) {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                tracing::error!(%message, "foxycat-terminal failed");
                ExitCode::FAILURE
            }
        },
    }
}
