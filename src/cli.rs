//! CLI contract for `foxycat-terminal` (`SPEC-TERM-001` FR-TERM-002/012/013).

use crate::app::LaunchSpec;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliAction {
    Run(LaunchSpec),
    Help,
    Version,
    InternalLoginExec { shell: String, argv0: String },
}

pub fn parse_args(args: &[String]) -> Result<CliAction, String> {
    match args {
        [] => Ok(CliAction::Run(LaunchSpec::LoginShell)),
        [flag] if flag == "--help" || flag == "-h" => Ok(CliAction::Help),
        [flag] if flag == "--version" || flag == "-V" => Ok(CliAction::Version),
        [flag, shell, argv0] if flag == "--internal-login-exec" => {
            if shell.is_empty() || argv0.is_empty() {
                Err("invalid internal login-exec arguments".to_owned())
            } else {
                Ok(CliAction::InternalLoginExec {
                    shell: shell.clone(),
                    argv0: argv0.clone(),
                })
            }
        }
        [flag, program, rest @ ..] if flag == "-e" => {
            if program.is_empty() {
                Err("-e requires a command".to_owned())
            } else {
                Ok(CliAction::Run(LaunchSpec::Command {
                    program: program.clone(),
                    args: rest.to_vec(),
                }))
            }
        }
        [flag, ..] if flag == "-e" => Err("-e requires a command".to_owned()),
        _ => {
            Err("usage: foxycat-terminal [-e <command> [args...]] [--help] [--version]".to_owned())
        }
    }
}

pub const USAGE: &str = "foxycat-terminal - FoxyCat terminal emulator (SPEC-TERM-001)

Usage:
  foxycat-terminal                    Start the default login shell
  foxycat-terminal -e <command> [args...]  Execute a command directly (no shell)
  foxycat-terminal --help             Show this help
  foxycat-terminal --version          Show version
";

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    /// REQ: FR-TERM-002/013 — CLI accepts no args (login shell), `-e` direct
    /// argv with literal shell metacharacters, help/version, and rejects
    /// malformed invocations.
    #[test]
    fn parses_cli_and_direct_command_argv() {
        assert_eq!(
            parse_args(&args(&[])),
            Ok(CliAction::Run(LaunchSpec::LoginShell))
        );
        assert_eq!(
            parse_args(&args(&[
                "-e",
                "/bin/echo",
                "a; rm -rf /",
                "$(id)",
                "--help",
            ])),
            Ok(CliAction::Run(LaunchSpec::Command {
                program: "/bin/echo".to_owned(),
                args: vec![
                    "a; rm -rf /".to_owned(),
                    "$(id)".to_owned(),
                    "--help".to_owned(),
                ],
            }))
        );
        assert_eq!(
            parse_args(&args(&["-e", "--help"])),
            Ok(CliAction::Run(LaunchSpec::Command {
                program: "--help".to_owned(),
                args: Vec::new(),
            }))
        );
        assert_eq!(parse_args(&args(&["--help"])), Ok(CliAction::Help));
        assert_eq!(parse_args(&args(&["-h"])), Ok(CliAction::Help));
        assert_eq!(parse_args(&args(&["--version"])), Ok(CliAction::Version));
        assert_eq!(parse_args(&args(&["-V"])), Ok(CliAction::Version));
        assert!(parse_args(&args(&["-e"])).is_err());
        assert!(parse_args(&args(&["-e", ""])).is_err());
        assert!(parse_args(&args(&["unknown"])).is_err());
        assert!(parse_args(&args(&["--internal-login-exec", "/bin/sh"])).is_err());
        assert_eq!(
            parse_args(&args(&["--internal-login-exec", "/bin/sh", "-sh"])),
            Ok(CliAction::InternalLoginExec {
                shell: "/bin/sh".to_owned(),
                argv0: "-sh".to_owned(),
            })
        );
    }
}
