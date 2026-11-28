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
}

/// True if a filesystem event can affect the index.
///
/// Only Markdown files outside the internal `.memor/` directory matter.
/// Directory events count as relevant: a new directory may contain notes.
pub fn is_index_relevant(root: &Path, path: &Path) -> bool {
    // Fast absolute-prefix check for the internal dir (events are absolute).
    if path.starts_with(root.join(".memor")) {
        return false;
    }
    let rel = path.strip_prefix(root).unwrap_or(path);
    let rel_str = rel.to_string_lossy().replace('\\', "/");
    if rel_str == ".memor" || rel_str.starts_with(".memor/") {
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
    let vault = Vault::open(&root)?;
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
                let relevant = events.iter().any(|e| {
                    e.event
                        .paths
                        .iter()
                        .any(|p| is_index_relevant(vault.root(), p))
                });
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
    let mut store = crate::store::Store::open(vault)?;
    let (changed, chunks) = store.scan()?;
    #[cfg(feature = "embed")]
    let embedded = match embedder {
        Some(e) => store.embed_pending(e, cfg.embed_limit)?,
        None => 0,
    };
    #[cfg(not(feature = "embed"))]
    let embedded = 0;
    let _ = embedded;
    println!("reconciled: {changed} changed, {chunks} chunks, {embedded} embedded");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        std::env::temp_dir().join("memor-watch-test")
    }

    #[test]
    fn ignores_internal_dir() {
        let r = root();
        assert!(!is_index_relevant(&r, &r.join(".memor/memor.db")));
        assert!(!is_index_relevant(&r, &r.join(".memor/trash/x.md")));
        assert!(!is_index_relevant(&r, &r.join(".memor")));
    }

    #[test]
    fn filters_by_extension() {
        let r = root();
        assert!(is_index_relevant(&r, &r.join("notes/a.md")));
        assert!(is_index_relevant(&r, &r.join("A.MD")));
        assert!(!is_index_relevant(&r, &r.join("notes/a.txt")));
        assert!(!is_index_relevant(&r, &r.join("photo.png")));
        assert!(!is_index_relevant(&r, &r.join("notes/noext")));
    }
}
