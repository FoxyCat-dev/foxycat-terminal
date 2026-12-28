//! Process-level CLI smoke tests (`SPEC-TERM-001` FR-TERM-002/012/013).

use std::process::Command;

/// REQ: FR-TERM-002 — binary help/version and argument errors exit with the
/// documented codes without requiring a Wayland display.
#[test]
fn cli_help_version_and_errors() {
    let binary = env!("CARGO_BIN_EXE_foxycat-terminal");
    let help = Command::new(binary).arg("--help").output().unwrap();
    assert!(help.status.success());
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(help_text.contains("foxycat-terminal"));
    assert!(help_text.contains("-e <command>"));

    let version = Command::new(binary).arg("--version").output().unwrap();
    assert!(version.status.success());
    assert!(String::from_utf8_lossy(&version.stdout).contains(env!("CARGO_PKG_VERSION")));

    let invalid = Command::new(binary).arg("-e").output().unwrap();
    assert_eq!(invalid.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("-e requires a command"));
}
