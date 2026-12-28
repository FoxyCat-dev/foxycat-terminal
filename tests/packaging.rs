//! Packaging and dependency contract tests (`SPEC-TERM-001` NFR-TERM-001).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const MANIFEST_DIR: &str = env!("CARGO_MANIFEST_DIR");

fn repo_path(relative: &str) -> PathBuf {
    Path::new(MANIFEST_DIR).join(relative)
}

/// REQ: NFR-TERM-001 — no Qt/GTK dependency, shared crates pinned to exact
/// `foxycat-common` revisions, alacritty_terminal core present, and the
/// Makefile installs the release binary.
#[test]
fn dependency_audit_and_install_target() {
    let manifest = fs::read_to_string(repo_path("Cargo.toml")).unwrap();
    let mut pinned = 0;
    let mut in_dependencies = false;
    for raw in manifest.lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            in_dependencies = line == "[dependencies]";
            continue;
        }
        if !in_dependencies || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let dependency = line.split('=').next().unwrap_or("").trim();
        let lower = dependency.to_ascii_lowercase();
        assert!(
            !lower.contains("gtk") && !lower.contains("qt"),
            "forbidden GUI toolkit dependency: {dependency}"
        );
        if dependency.starts_with("foxycat-") {
            pinned += 1;
            assert!(
                line.contains("git = \"https://github.com/FoxyCat-dev/foxycat-common\"")
                    && line.contains("rev = \""),
                "shared crate must be pinned to a git revision: {line}"
            );
            assert!(
                !line.contains("branch =") && !line.contains("tag ="),
                "shared crate must not float on branch/tag: {line}"
            );
            let rev = line
                .split("rev = \"")
                .nth(1)
                .and_then(|rest| rest.split('"').next())
                .unwrap_or("");
            assert_eq!(rev.len(), 40);
            assert!(rev.chars().all(|ch| ch.is_ascii_hexdigit()));
        }
    }
    assert_eq!(pinned, 3);
    assert!(
        manifest.contains("alacritty_terminal = \"0.26\""),
        "terminal core must reuse alacritty_terminal"
    );
    assert!(repo_path("LICENSE").is_file());
    assert!(repo_path("assets/plus.png").is_file());

    let makefile = fs::read_to_string(repo_path("Makefile")).unwrap();
    assert!(makefile.contains("target/release/foxycat-terminal"));
    assert!(makefile.contains("$(BINDIR)/foxycat-terminal"));
    let has_make = Command::new("make")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok();
    if has_make {
        let temp = tempfile::tempdir().unwrap();
        let dry_run = Command::new("make")
            .arg("-n")
            .arg("install-binary")
            .arg(format!("DESTDIR={}", temp.path().display()))
            .arg("PREFIX=/usr")
            .current_dir(MANIFEST_DIR)
            .output()
            .unwrap();
        assert!(dry_run.status.success());
        let commands = String::from_utf8_lossy(&dry_run.stdout);
        assert!(
            commands.contains("target/release/foxycat-terminal")
                && commands.contains(&format!(
                    "{}/usr/bin/foxycat-terminal",
                    temp.path().display()
                )),
            "unexpected install plan:\n{commands}"
        );
    }
}
