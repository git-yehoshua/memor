//! File watcher (M3): debounced notify events trigger authoritative rescans.
//!
//! The watcher is only a fast notification mechanism, never the source of
//! truth. The authoritative process stays:
//!
//! ```text
//! watcher event → scan (compare actual files and hashes) → update revisions/indexes
//! ```
//!
//! Any watcher error, overflow, or uncertainty falls back to a full scan.

#[cfg(feature = "embed")]
use crate::embed::EmbeddingProvider;
use crate::exclude::ExcludeSet;
use crate::vault::Vault;
use anyhow::Result;
use notify_debouncer_full::{DebounceEventResult, new_debouncer, notify::RecursiveMode};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub struct WatchConfig {
    pub debounce: Duration,
    /// Keep a warm embedder and incrementally embed changed chunks (embed build only).
    pub embed: bool,
    pub embed_limit: usize,
    /// In-memory extra exclude patterns (same semantics as `--exclude`).
    pub exclude: Vec<String>,
}

/// True if a filesystem event can affect the index.
///
/// Only non-excluded Markdown files outside the internal `.memor/` directory
/// matter. A change to `.memorignore` itself matters (rules may have
/// changed). Directory events count as relevant: a new directory may contain
/// notes. Uses the same [`ExcludeSet`] matcher as scan/doctor.
pub fn is_index_relevant(root: &Path, path: &Path, excludes: &ExcludeSet) -> bool {
    // Fast absolute-prefix check for the internal dir (events are absolute).
    if path.starts_with(root.join(".memor")) {
        return false;
    }
    let rel = path.strip_prefix(root).unwrap_or(path);
    let rel_str = rel.to_string_lossy().replace('\\', "/");
    if rel_str == ".memor" || rel_str.starts_with(".memor/") {
        return false;
    }
    // A rules change rescans with the new rules.
    if rel_str == ".memorignore" || rel_str.ends_with("/.memorignore") {
        return true;
    }
    if excludes.matches_rel(&rel_str) {
        return false;
    }
    if path.is_dir() {
        return true;
    }
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("md"))
        .unwrap_or(false)
}

/// Run the watch loop until the process is stopped (Ctrl-C).
/// Each debounced batch of relevant events triggers one reconciling scan.
pub fn watch_loop(root: PathBuf, cfg: WatchConfig) -> Result<()> {
    #[cfg(not(feature = "embed"))]
    if cfg.embed {
        anyhow::bail!("--embed needs the embed build; rebuild with --features embed");
    }
    let vault = Vault::open_existing(&root)?;
    // Fail fast on an uninitialized vault: only `memor init` bootstraps.
    crate::store::Store::open_existing(&vault)?;
    println!(
        "watching {} (debounce {}ms{})",
        vault.root().display(),
        cfg.debounce.as_millis(),
        if cfg.embed {
            ", incremental embed on"
        } else {
            ""
        }
    );

    // Startup reconciliation: the index may predate the watcher.
    reconcile(&vault, None, &cfg)?;

    #[cfg(feature = "embed")]
    let mut warm: Option<crate::embed::fastembed_provider::BgeSmallEmbedder> = if cfg.embed {
        match crate::embed::fastembed_provider::BgeSmallEmbedder::load() {
            Ok(e) => {
                println!("embedder warmed ({})", e.model_id());
                Some(e)
            }
            Err(err) => {
                eprintln!("embedder unavailable, watching without incremental embed: {err:#}");
                None
            }
        }
    } else {
        None
    };

    let (tx, rx) = std::sync::mpsc::channel::<DebounceEventResult>();
    let mut debouncer = new_debouncer(cfg.debounce, None, move |res| {
        let _ = tx.send(res);
    })?;
    debouncer.watch(vault.root(), RecursiveMode::Recursive)?;

    for res in rx {
        match res {
            Ok(events) => {
                let relevant = {
                    let excludes = ExcludeSet::load(vault.root(), &cfg.exclude);
                    events.iter().any(|e| {
                        e.event
                            .paths
                            .iter()
                            .any(|p| is_index_relevant(vault.root(), p, &excludes))
                    })
                };
                if !relevant {
                    continue;
                }
                #[cfg(feature = "embed")]
                {
                    if let Err(err) = reconcile(&vault, warm.as_mut().map(|e| e as _), &cfg) {
                        eprintln!("reconcile failed: {err:#}");
                    }
                }
                #[cfg(not(feature = "embed"))]
                {
                    if let Err(err) = reconcile(&vault, None, &cfg) {
                        eprintln!("reconcile failed: {err:#}");
                    }
                }
            }
            Err(errs) => {
                // Rescan on uncertainty: overflow, watcher errors, lost events.
                eprintln!(
                    "watcher reported {} error(s), falling back to full scan",
                    errs.len()
                );
                #[cfg(feature = "embed")]
                {
                    if let Err(err) = reconcile(&vault, warm.as_mut().map(|e| e as _), &cfg) {
                        eprintln!("reconcile failed: {err:#}");
                    }
                }
                #[cfg(not(feature = "embed"))]
                {
                    if let Err(err) = reconcile(&vault, None, &cfg) {
                        eprintln!("reconcile failed: {err:#}");
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(feature = "embed")]
type Embedder<'a> = &'a mut dyn crate::embed::EmbeddingProvider;

#[cfg(not(feature = "embed"))]
type Embedder<'a> = Option<&'a mut ()>;

/// One authoritative pass: scan (hash-compare) then fill embedding gaps.
#[cfg_attr(not(feature = "embed"), allow(unused_variables))]
fn reconcile(
    vault: &Vault,
    #[cfg(feature = "embed")] embedder: Option<Embedder<'_>>,
    #[cfg(not(feature = "embed"))] _embedder: Embedder<'_>,
    cfg: &WatchConfig,
) -> Result<()> {
    let mut store = crate::store::Store::open_existing(vault)?;
    // Reload rules every pass so `.memorignore` edits take effect; the
    // rescan itself goes through the shared walker. Single-pass embed only:
    // watch never loops to completion (see `embed` command for that).
    let report = store.scan_with_excludes(&cfg.exclude, false)?;
    #[cfg(feature = "embed")]
    let processed = match embedder {
        Some(e) => {
            let owner = crate::store::intake_owner("watch");
            if store.try_acquire_intake_lease(&owner, crate::store::INTAKE_LEASE_TTL_MS)? {
                let result = store.process_pending(
                    e,
                    if cfg.embed_limit == 0 {
                        None
                    } else {
                        Some(cfg.embed_limit)
                    },
                    None,
                    Some(&owner),
                );
                let released = store.release_intake_lease(&owner);
                let processed = result?;
                released?;
                Some(processed)
            } else {
                Some(crate::store::ProcessReport {
                    completed: false,
                    stop_reason: Some("another intake worker is running; skipped".to_string()),
                    embedded_chunks: 0,
                    pending_before: store.vec_pending_count()?,
                    pending_after: store.vec_pending_count()?,
                    semantic_edges: 0,
                    communities: store.community_count()?,
                })
            }
        }
        None => None,
    };
    #[cfg(not(feature = "embed"))]
    let processed: Option<()> = None;
    #[cfg(feature = "embed")]
    {
        let embedded = processed.as_ref().map(|p| p.embedded_chunks).unwrap_or(0);
        println!(
            "reconciled: {} changed, {} chunks, {} purged, {} embedded ({})",
            report.changed,
            report.total_chunks,
            report.excluded_purged,
            embedded,
            match processed.as_ref() {
                Some(p) if p.completed => "processing complete".to_string(),
                Some(p) => format!(
                    "processing incomplete: {} chunk(s) pending, {}",
                    p.pending_after,
                    p.stop_reason.as_deref().unwrap_or("unknown")
                ),
                None => "embedder unavailable; processing incomplete".to_string(),
            }
        );
    }
    #[cfg(not(feature = "embed"))]
    {
        let _ = processed;
        println!(
            "reconciled: {} changed, {} chunks, {} purged, 0 embedded (embeddings disabled; non-embed build \u{2014} processing incomplete)",
            report.changed, report.total_chunks, report.excluded_purged
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        std::env::temp_dir().join("memor-watch-test")
    }

    fn defaults() -> ExcludeSet {
        ExcludeSet::default_only()
    }

    #[test]
    fn ignores_internal_dir() {
        let r = root();
        let ex = defaults();
        assert!(!is_index_relevant(&r, &r.join(".memor/memor.db"), &ex));
        assert!(!is_index_relevant(&r, &r.join(".memor/trash/x.md"), &ex));
        assert!(!is_index_relevant(&r, &r.join(".memor"), &ex));
    }

    #[test]
    fn filters_by_extension() {
        let r = root();
        let ex = defaults();
        assert!(is_index_relevant(&r, &r.join("notes/a.md"), &ex));
        assert!(is_index_relevant(&r, &r.join("A.MD"), &ex));
        assert!(!is_index_relevant(&r, &r.join("notes/a.txt"), &ex));
        assert!(!is_index_relevant(&r, &r.join("photo.png"), &ex));
        assert!(!is_index_relevant(&r, &r.join("notes/noext"), &ex));
    }

    #[test]
    fn honors_excludes_and_memorignore_changes() {
        let r = root();
        let ex = ExcludeSet::load(std::path::Path::new("."), &["vendor".to_string()]);
        // Built-in default: node_modules never triggers.
        assert!(!is_index_relevant(&r, &r.join("node_modules/p/r.md"), &ex));
        // CLI-equivalent extra pattern.
        assert!(!is_index_relevant(&r, &r.join("vendor/lib/x.md"), &ex));
        // Non-default hidden folders stay indexed...
        assert!(is_index_relevant(&r, &r.join(".github/c.md"), &ex));
        // ...unless excluded via the same matcher.
        let ex2 = ExcludeSet::load(std::path::Path::new("."), &[".github".to_string()]);
        assert!(!is_index_relevant(&r, &r.join(".github/c.md"), &ex2));
        // A rules change always triggers a rescan.
        assert!(is_index_relevant(&r, &r.join(".memorignore"), &defaults()));
    }
}
