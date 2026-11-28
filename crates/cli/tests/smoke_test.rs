//! Smoke tests for the CLI.

use std::process::Command;

#[test]
fn cli_help_prints_usage() {
    let output = Command::new("cargo")
        .args(["run", "-p", "kaval-cli", "--", "--help"])
        .current_dir(env!("CARGO_MANIFEST_DIR").replace("crates/cli", ""))
        .output()
        .expect("failed to run cargo");

    assert!(output.status.success(), "CLI --help should exit successfully");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("kaval"), "should contain binary name");
    assert!(stdout.contains("--help"), "should show help flag");
    assert!(stdout.contains("--config"), "should show config flag");
    assert!(stdout.contains("--provider"), "should show provider flag");
    assert!(stdout.contains("--model"), "should show model flag");
    assert!(stdout.contains("--api-key"), "should show api-key flag");
    assert!(stdout.contains("--sandbox-mode"), "should show sandbox-mode flag");
    assert!(stdout.contains("--max-agents"), "should show max-agents flag");
    assert!(stdout.contains("--token-budget"), "should show token-budget flag");
    assert!(stdout.contains("--headless"), "should show headless flag");
    assert!(stdout.contains("--prompt"), "should show prompt flag");
}

#[test]
fn cli_version_prints_version() {
    let output = Command::new("cargo")
        .args(["run", "-p", "kaval-cli", "--", "--version"])
        .current_dir(env!("CARGO_MANIFEST_DIR").replace("crates/cli", ""))
        .output()
        .expect("failed to run cargo");

    assert!(output.status.success(), "CLI --version should exit successfully");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("kaval"), "should contain binary name");
    assert!(stdout.contains("0.1.0"), "should contain version");
}
