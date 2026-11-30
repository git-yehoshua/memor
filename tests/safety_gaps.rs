//! Safety gaps (docs/history/handoff-safety-gaps.md): vault gating per
//! entry point, `initialize_vault` confinement, `init` still bootstraps.
//!
//! All vaults are throwaway tempdirs. The committed fixture vault and any
//! real vault are never touched.

use assert_cmd::Command;
use predicates::prelude::*;
use std::path::PathBuf;
use std::time::Duration;

fn memor() -> Command {
    Command::cargo_bin("memor").expect("memor binary builds")
}

/// A vault path inside a tempdir that does not exist yet.
fn missing_vault() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let vault = dir.path().join("vault");
    assert!(!vault.exists());
    (dir, vault)
}

/// An existing directory holding one note but no `.memor/` index.
fn uninitialized_vault() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let vault = dir.path().join("vault");
    std::fs::create_dir_all(&vault).expect("mkdir");
    std::fs::write(vault.join("note.md"), "# Throwaway\n\nFiller.\n").expect("write note");
    assert!(!vault.join(".memor").exists());
    (dir, vault)
}

/// Every non-`init` command must refuse a missing vault, naming the path
/// and pointing at `memor init`.
fn assert_gate_missing(cmd: &str, extra: &[&str]) {
    let (_dir, vault) = missing_vault();
    let want_path = vault.to_string_lossy().to_string();
    let mut c = memor();
    c.arg("--vault")
        .arg(&vault)
        .arg(cmd)
        .args(extra)
        .timeout(Duration::from_secs(20));
    c.assert().failure().stderr(
        predicate::str::contains("memor init").and(predicate::str::contains(want_path.as_str())),
    );
}

#[test]
fn status_refuses_missing_vault() {
    assert_gate_missing("status", &[]);
}

#[test]
fn search_refuses_missing_vault() {
    assert_gate_missing("search", &["hello"]);
}

#[test]
fn scan_refuses_missing_vault() {
    assert_gate_missing("scan", &[]);
}

#[test]
fn embed_refuses_missing_vault() {
    // The gate fires before any embed/feature logic in both builds.
    assert_gate_missing("embed", &[]);
}

#[test]
fn rebuild_refuses_missing_vault() {
    assert_gate_missing("rebuild", &[]);
}

#[test]
fn doctor_refuses_missing_vault() {
    assert_gate_missing("doctor", &[]);
}

#[test]
fn validate_refuses_missing_vault() {
    assert_gate_missing("validate", &[]);
}

#[test]
fn watch_refuses_missing_vault() {
    // Must fail fast at startup, never enter the watch loop.
    assert_gate_missing("watch", &[]);
}

#[test]
fn serve_refuses_missing_vault() {
    // Must fail fast at startup: no bind, no model load.
    assert_gate_missing("serve", &["--port", "18931"]);
}

#[test]
fn mcp_refuses_missing_vault() {
    // Must fail fast at startup, never serve tools.
    assert_gate_missing("mcp", &[]);
}

#[test]
fn bad_memor_vault_env_is_refused() {
    let (_dir, vault) = missing_vault();
    let want_path = vault.to_string_lossy().to_string();
    let mut c = memor();
    c.env("MEMOR_VAULT", &vault)
        .arg("status")
        .timeout(Duration::from_secs(20));
    c.assert().failure().stderr(
        predicate::str::contains("memor init").and(predicate::str::contains(want_path.as_str())),
    );
}

#[test]
fn status_refuses_uninitialized_vault() {
    let (_dir, vault) = uninitialized_vault();
    let want_path = vault.to_string_lossy().to_string();
    let mut c = memor();
    c.arg("--vault")
        .arg(&vault)
        .arg("status")
        .timeout(Duration::from_secs(20));
    c.assert().failure().stderr(
        predicate::str::contains("memor init").and(predicate::str::contains(want_path.as_str())),
    );
    // The refusal must not bootstrap anything.
    assert!(!vault.join(".memor").exists());
}

#[test]
fn init_still_bootstraps_missing_vault() {
    let (_dir, vault) = missing_vault();
    memor()
        .arg("--vault")
        .arg(&vault)
        .arg("init")
        .timeout(Duration::from_secs(60))
        .assert()
        .success();
    assert!(vault.join(".memor").join("memor.db").is_file());
    // And the fresh vault is immediately usable.
    memor()
        .arg("--vault")
        .arg(&vault)
        .arg("status")
        .timeout(Duration::from_secs(60))
        .assert()
        .success()
        .stderr(predicate::str::is_empty().from_utf8());
}

/// `initialize_vault` takes no path: a caller-supplied `vault` argument is
/// ignored, the configured vault is served, and nothing is created
/// elsewhere.
#[test]
fn initialize_vault_ignores_caller_supplied_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vault_a = dir.path().join("vaultA");
    let vault_b = dir.path().join("vaultB");
    std::fs::create_dir_all(&vault_a).expect("mkdir A");
    std::fs::write(vault_a.join("a-note.md"), "# A\n\nFiller.\n").expect("write");
    assert!(!vault_b.exists());
    // The configured vault must be initialized: `mcp` refuses otherwise.
    memor()
        .arg("--vault")
        .arg(&vault_a)
        .arg("init")
        .timeout(Duration::from_secs(60))
        .assert()
        .success();

    let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"probe","version":"0"}}}"#;
    let notified = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
    // A caller-supplied path must not steer the server anywhere.
    let call = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "initialize_vault",
            "arguments": { "vault": vault_b }
        }
    });
    let lines = [init, notified, &call.to_string()].join("\n") + "\n";

    let out = memor()
        .arg("--vault")
        .arg(&vault_a)
        .arg("mcp")
        .write_stdin(lines)
        .timeout(Duration::from_secs(60))
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8(out).expect("stdout is UTF-8");

    // The configured vault is reported — never the caller-supplied path.
    // (The response is JSON-escaped, so match on the vault dir names.)
    assert!(
        text.contains("vault ready at") && text.contains("vaultA"),
        "server must serve the configured vault, got: {text}"
    );
    assert!(
        !text.contains("vaultB"),
        "caller-supplied path must never appear in output, got: {text}"
    );
    // The foreign path is untouched: no dir, no index.
    assert!(!vault_b.exists(), "caller path must never be created");
}
