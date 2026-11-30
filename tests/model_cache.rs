//! Model cache default (docs/history/handoff-model-cache-default.md).
//!
//! - Unset env resolves to the per-user default, never the cwd.
//! - Explicit `FASTEMBED_CACHE_DIR` wins; `HF_HOME` wins over that
//!   (matching fastembed's own precedence).
//! - Gate: with the env var unset and the endpoint unreachable, embed and
//!   search succeed off the warm shared cache with no download and no
//!   strays in the vault or cwd. Skips when the shared cache is cold.
//! - Resolver failure degrades: FTS and hybrid search work keyword-only;
//!   vector search and embed fail with a message naming the cache.
//!
//! All vaults are throwaway tempdirs. The shared model cache is only ever
//! read (snapshotted before/after the gate test); real vaults, global
//! config, and the repo's own stray folders are never touched.

#![cfg(feature = "embed")]

use assert_cmd::Command;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn memor() -> Command {
    Command::cargo_bin("memor").expect("memor binary builds")
}

/// This PC's warm shared cache must already hold the model file; without it
/// any load would need the network, so model-dependent tests skip instead
/// of downloading (in CI the cache step warms it; locally it is warm).
fn warm_cache_has_model() -> bool {
    let cache = memor::embed::resolve_model_cache()
        .map(|r| r.path)
        .unwrap_or_default();
    if cache.as_os_str().is_empty() {
        return false;
    }
    let mut stack = vec![cache];
    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.is_file()
                && p.file_name().and_then(|n| n.to_str()) == Some("model_optimized.onnx")
                && e.metadata().map(|m| m.len()).unwrap_or(0) > 1_000_000
            {
                return true;
            }
        }
    }
    false
}

/// Recursive `(relative-path, bytes)` snapshot of a directory, sorted.
/// Proves the shared cache is only read, never written.
fn snapshot_files(root: &Path) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.is_file() {
                let rel = p
                    .strip_prefix(root)
                    .map(|r| r.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default();
                out.push((rel, e.metadata().map(|m| m.len()).unwrap_or(0)));
            }
        }
    }
    out.sort();
    out
}

/// Assert no `.fastembed_cache` exists anywhere under `root`.
fn assert_no_stray(root: &Path) {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                assert_ne!(
                    p.file_name().and_then(|n| n.to_str()),
                    Some(".fastembed_cache"),
                    "stray model cache created at {}",
                    p.display()
                );
                stack.push(p);
            }
        }
    }
}

/// Throwaway vault with one distinctive note. Returns (tempdir, vault).
fn note_vault() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let vault = dir.path().join("vault");
    std::fs::create_dir_all(&vault).expect("mkdir vault");
    std::fs::write(
        vault.join("note.md"),
        "# Cache Probe\n\nThe quokka keeps a warm burrow.\n",
    )
    .expect("write note");
    (dir, vault)
}

/// Child env with no cache configuration: empty counts as unset for the
/// resolver (and is sanitized before fastembed reads it), so this is the
/// "env var unset" case even on machines where the parent has them set.
/// The unreachable endpoint turns any would-be download into a fast error.
fn no_cache_env(c: &mut Command) -> &mut Command {
    c.env("FASTEMBED_CACHE_DIR", "")
        .env("HF_HOME", "")
        .env("XDG_CACHE_HOME", "")
        .env("HF_ENDPOINT", "https://127.0.0.1:1")
}

/// Fully poisoned env: no home either, so resolution must fail.
fn unresolvable_env(c: &mut Command) -> &mut Command {
    no_cache_env(c).env("USERPROFILE", "").env("HOME", "")
}

/// Gate test (condition 2): env var unset, shared cache warm, endpoint
/// unreachable — embed and all three search modes succeed with no download
/// and nothing created in the vault or cwd.
#[test]
fn gate_uses_warm_shared_cache_with_no_download() {
    if !warm_cache_has_model() {
        eprintln!("skip: shared model cache is cold (no model_optimized.onnx)");
        return;
    }
    let shared = memor::embed::resolve_model_cache().expect("default resolves");
    let before = snapshot_files(&shared.path);
    assert!(!before.is_empty(), "shared cache snapshot is empty");

    let (dir, vault) = note_vault();
    let proj = dir.path().join("proj");
    std::fs::create_dir_all(&proj).expect("mkdir proj");

    memor()
        .current_dir(&proj)
        .env("FASTEMBED_CACHE_DIR", "")
        .env("HF_HOME", "")
        .arg("--vault")
        .arg(&vault)
        .arg("init")
        .timeout(Duration::from_secs(60))
        .assert()
        .success();

    let out = no_cache_env(memor().current_dir(&proj))
        .arg("--vault")
        .arg(&vault)
        .arg("embed")
        .timeout(Duration::from_secs(300))
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8(out).expect("stdout is UTF-8");
    assert!(
        text.contains("\"embedded\""),
        "embed must report embedded count, got: {text}"
    );

    for mode in ["fts", "vector", "hybrid"] {
        let out = no_cache_env(memor().current_dir(&proj))
            .arg("--vault")
            .arg(&vault)
            .arg("search")
            .arg("quokka burrow")
            .arg("--mode")
            .arg(mode)
            .timeout(Duration::from_secs(300))
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        let text = String::from_utf8(out).expect("stdout is UTF-8");
        assert!(
            text.contains("note.md"),
            "{mode} search must find the note, got: {text}"
        );
    }

    assert_no_stray(dir.path());
    assert_eq!(
        before,
        snapshot_files(&shared.path),
        "shared cache must be unchanged (read-only use)"
    );
}

/// Resolver failure degrades (condition 3): FTS and hybrid search keep
/// working keyword-only with a clear warning; vector search and embed fail
/// with a message naming the cache.
#[test]
fn resolver_failure_degrades_to_fts_only() {
    if !warm_cache_has_model() {
        eprintln!("skip: shared model cache is cold (no model_optimized.onnx)");
        return;
    }
    let (dir, vault) = note_vault();
    let proj = dir.path().join("proj");
    std::fs::create_dir_all(&proj).expect("mkdir proj");

    memor()
        .current_dir(&proj)
        .arg("--vault")
        .arg(&vault)
        .arg("init")
        .timeout(Duration::from_secs(60))
        .assert()
        .success();
    // Embed while resolution works so the vault has vectors (hybrid then
    // attempts a model load and must degrade instead of failing).
    no_cache_env(memor().current_dir(&proj))
        .arg("--vault")
        .arg(&vault)
        .arg("embed")
        .timeout(Duration::from_secs(300))
        .assert()
        .success();

    // FTS never loads the model: unaffected.
    unresolvable_env(memor().current_dir(&proj))
        .arg("--vault")
        .arg(&vault)
        .arg("search")
        .arg("quokka")
        .arg("--mode")
        .arg("fts")
        .timeout(Duration::from_secs(120))
        .assert()
        .success();

    // Hybrid degrades to keyword-only with a clear warning on stderr.
    let out = unresolvable_env(memor().current_dir(&proj))
        .arg("--vault")
        .arg(&vault)
        .arg("search")
        .arg("quokka")
        .arg("--mode")
        .arg("hybrid")
        .timeout(Duration::from_secs(120))
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8(out.stdout).expect("stdout is UTF-8");
    let stderr = String::from_utf8(out.stderr).expect("stderr is UTF-8");
    assert!(
        stdout.contains("note.md"),
        "degraded hybrid must still find the note, got: {stdout}"
    );
    assert!(
        stderr.contains("FTS-only"),
        "degraded hybrid must warn on stderr, got: {stderr}"
    );

    // Vector search and embed cannot work without the model: they fail,
    // but the error names the cache instead of a bare download failure.
    for args in [vec!["search", "quokka", "--mode", "vector"], vec!["embed"]] {
        let out = unresolvable_env(memor().current_dir(&proj))
            .arg("--vault")
            .arg(&vault)
            .args(&args)
            .timeout(Duration::from_secs(120))
            .assert()
            .failure()
            .get_output()
            .clone();
        let stderr = String::from_utf8(out.stderr).expect("stderr is UTF-8");
        assert!(
            stderr.contains("cache"),
            "{args:?} failure must name the model cache, got: {stderr}"
        );
    }

    assert_no_stray(dir.path());
}

/// `doctor` reports the effective cache path and warns on strays, without
/// failing. Needs no model, so it runs even with a cold cache.
#[test]
fn doctor_reports_cache_and_stray_warnings() {
    let (dir, vault) = note_vault();
    let proj = dir.path().join("proj");
    std::fs::create_dir_all(&proj).expect("mkdir proj");
    std::fs::create_dir_all(vault.join(".fastembed_cache")).expect("plant vault stray");

    memor()
        .current_dir(&proj)
        .arg("--vault")
        .arg(&vault)
        .arg("init")
        .timeout(Duration::from_secs(60))
        .assert()
        .success();

    let out = no_cache_env(memor().current_dir(&proj))
        .arg("--vault")
        .arg(&vault)
        .arg("doctor")
        .timeout(Duration::from_secs(60))
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let report: serde_json::Value = serde_json::from_slice(&out).expect("doctor prints JSON");
    let cache = &report["model_cache"];
    assert!(
        cache["path"].as_str().is_some_and(|p| !p.is_empty()),
        "doctor must print the effective cache path, got: {cache}"
    );
    assert!(
        ["hf_home", "fastembed_cache_dir", "default"]
            .contains(&cache["source"].as_str().unwrap_or_default()),
        "doctor must print the cache source, got: {cache}"
    );
    let empty_issues = vec![];
    let issues = report["issues"]
        .as_array()
        .map(|a| a.as_slice())
        .unwrap_or(&empty_issues);
    let strays: Vec<&serde_json::Value> = issues
        .iter()
        .filter(|i| i["kind"] == "stray-model-cache")
        .collect();
    assert_eq!(strays.len(), 1, "vault stray must warn, got: {report}");
    assert_eq!(strays[0]["severity"], "warn");
    assert!(
        strays[0]["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("safe to delete"),
        "stray warning must say deletion is safe, got: {}",
        strays[0]
    );

    // Warnings are not errors: validate stays green.
    memor()
        .current_dir(&proj)
        .arg("--vault")
        .arg(&vault)
        .arg("validate")
        .timeout(Duration::from_secs(60))
        .assert()
        .success();

    // Unresolvable home: doctor still succeeds and says so plainly.
    let out = unresolvable_env(memor().current_dir(&proj))
        .arg("--vault")
        .arg(&vault)
        .arg("doctor")
        .timeout(Duration::from_secs(60))
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let report: serde_json::Value = serde_json::from_slice(&out).expect("doctor prints JSON");
    assert_eq!(report["model_cache"]["source"], "unresolved");
    assert_eq!(report["model_cache"]["path"], "");
    assert_eq!(
        report["ok"], true,
        "stray warnings must not fail doctor, got: {report}"
    );
}
