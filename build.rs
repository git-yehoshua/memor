//! Build-time version stamp: `memor --version` prints
//! `memor <semver> (<short-hash>[-dirty]|unknown)`.
//!
//! The hash comes from `git rev-parse --short HEAD`; `-dirty` is appended
//! when `git status --porcelain` reports anything (including untracked
//! files). Every failure path falls back to `unknown` and never fails the
//! build (tarball without `.git`, no `git` on PATH, unexpected output).
//!
//! Freshness: `rerun-if-changed` covers `.git/HEAD` and the ref it names
//! (so new commits retrigger the script) plus the source inputs, so the
//! `-dirty` flag cannot go stale between incremental builds.

use std::path::PathBuf;
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

/// Resolve `.git` (directory or worktree file) to the git dir, if any.
fn git_dir() -> Option<PathBuf> {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let dotgit = manifest.join(".git");
    if dotgit.is_dir() {
        return Some(dotgit);
    }
    // Worktree checkout: `.git` is a file containing `gitdir: <path>`.
    let content = std::fs::read_to_string(&dotgit).ok()?;
    let rel = content.strip_prefix("gitdir: ")?.trim();
    let p = PathBuf::from(rel);
    Some(if p.is_absolute() { p } else { manifest.join(p) })
}

fn main() {
    // Source inputs: any of these changing must rebuild (and re-stamp).
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=Cargo.lock");
    println!("cargo:rerun-if-changed=src/");

    // VCS inputs: HEAD itself (covers detached HEAD) plus the ref it names
    // (covers new commits on a branch, where HEAD content is unchanged).
    if let Some(dir) = git_dir() {
        let head = dir.join("HEAD");
        println!("cargo:rerun-if-changed={}", head.display());
        if let Ok(content) = std::fs::read_to_string(&head) {
            if let Some(r) = content.strip_prefix("ref:").map(str::trim) {
                println!("cargo:rerun-if-changed={}", dir.join(r).display());
            }
        }
    }

    let hash = git(&["rev-parse", "--short", "HEAD"])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_hexdigit()));
    let dirty = git(&["status", "--porcelain"])
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    let stamp = match hash {
        Some(h) if dirty => format!("{h}-dirty"),
        Some(h) => h,
        None => "unknown".to_string(),
    };
    println!("cargo:rustc-env=MEMOR_BUILD_HASH={stamp}");
}
