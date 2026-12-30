//! `memor` CLI: init/scan/status/search/read/rebuild/validate + safe CRUD + mcp.
//!
//! The CLI is built before MCP becomes the main test interface so indexing,
//! retrieval, revisions, and recovery can be tested without an LLM.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
#[cfg(feature = "embed")]
use memor::embed::EmbeddingProvider;
use memor::store::NotesSort;
use memor::{Store, Vault};
use std::path::PathBuf;

// Binary name is defined once: the `[[bin]] name` in Cargo.toml, surfaced
// here via `env!("CARGO_BIN_NAME")` (used in the `command(name = ...)`
// attribute and in error strings below) so a future rename stays a one-line
// change in Cargo.toml. (The `store.rs` doctor strings are lib code where
// `CARGO_BIN_NAME` is unavailable, so they use the literal `memor embed`
// kept in sync with Cargo.toml.)

#[derive(Parser)]
#[command(name = env!("CARGO_BIN_NAME"), version = concat!(env!("CARGO_PKG_VERSION"), " (", env!("MEMOR_BUILD_HASH"), ")"), about = "Local-first Markdown second brain")]
struct Cli {
    /// Vault root (or set MEMOR_VAULT).
    #[arg(long, env = "MEMOR_VAULT", global = true)]
    vault: Option<PathBuf>,

    /// Vault registry file (default: user config dir). Env: MEMOR_VAULT_REGISTRY.
    #[arg(long = "registry", env = "MEMOR_VAULT_REGISTRY", global = true)]
    registry: Option<PathBuf>,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Manage the vault registry exposed by one `serve` UI.
    Vaults {
        #[command(subcommand)]
        cmd: VaultsCmd,
    },
    /// Create/open a vault and build the index.
    Init {
        /// Extra exclude patterns (same semantics as .memorignore; in-memory only).
        #[arg(long)]
        exclude: Vec<String>,
        /// List skipped paths and their reasons.
        #[arg(long, default_value_t = false)]
        verbose: bool,
    },
    /// Rescan changed Markdown files.
    Scan {
        /// Extra exclude patterns (same semantics as .memorignore; in-memory only).
        #[arg(long)]
        exclude: Vec<String>,
        /// List skipped paths and their reasons.
        #[arg(long, default_value_t = false)]
        verbose: bool,
    },
    /// Show note/chunk/revision counts plus embedding, semantic, edge and orphan health.
    Status,
    /// List unlinked notes with their state and reason; optionally mark one intentionally standalone.
    Orphans {
        /// Print the full JSON report instead of the compact text list.
        #[arg(long, default_value_t = false)]
        json: bool,
        /// Mark this vault-relative note path as intentionally standalone (persisted; note untouched).
        #[arg(long)]
        standalone: Option<String>,
        /// Reason for the standalone decision (required with --standalone).
        #[arg(long)]
        reason: Option<String>,
    },
    /// Hybrid search (FTS5 + vectors when embedded) with citations.
    Search {
        query: String,
        #[arg(long, default_value_t = 10)]
        limit: usize,
        /// Retrieval mode: fts, vector, or hybrid (default). Vector needs --features embed + embedded vault.
        #[arg(long, default_value = "hybrid")]
        mode: String,
        /// Max chunks per note in the returned top-k (default 2; 0 = unlimited).
        /// more_in_note means at least that many more matching chunks exist
        /// in that note, so re-query with --per-note 0 to see them. also_in
        /// lists other files with identical text.
        #[arg(long, default_value_t = memor::retrieval::MAX_HITS_PER_NOTE)]
        per_note: usize,
    },
    /// Assemble session context (standing rules + search fan-out + recency + audit tail) as JSON.
    Context {
        query: String,
        /// Max search hits to include.
        #[arg(long, default_value_t = 6)]
        limit: usize,
    },
    /// Embed unembedded chunks with local BGE-small (needs --features embed).
    /// Loops in batches until nothing is pending, printing progress.
    Embed {
        /// Maximum chunks to embed this run (default: no bound, embed all pending).
        #[arg(long)]
        limit: Option<usize>,
    },
    /// One-pass intake: scan -> embed pending -> rebuild semantic edges + communities -> health report.
    Intake,
    /// Checkpoint: scan + intake + verify status; fails if embeddings are pending
    /// or semantic data is stale. Optionally creates/updates a checkpoint note
    /// recording commit, branch, verification summary and open follow-ups.
    Checkpoint {
        /// Vault-relative path for a checkpoint note. Omit for sync + verify only.
        #[arg(long)]
        path: Option<String>,
        /// Full Markdown content for the checkpoint note (else generated;
        /// pass `-` to read content from stdin).
        #[arg(long, allow_hyphen_values = true)]
        content: Option<String>,
        /// Expected revision ID or SHA-256 when updating an existing note.
        #[arg(long)]
        expected: Option<String>,
        /// Git commit hash recorded in the generated checkpoint note.
        #[arg(long)]
        commit: Option<String>,
        /// Git branch recorded in the generated checkpoint note.
        #[arg(long)]
        branch: Option<String>,
        /// Short summary recorded in the generated checkpoint note.
        #[arg(long)]
        summary: Option<String>,
        /// Verification summary recorded in the generated checkpoint note.
        #[arg(long)]
        verification: Option<String>,
        /// Open follow-up item (repeatable).
        #[arg(long = "follow-up")]
        follow_up: Vec<String>,
        /// Reason recorded in the revision/audit log and generated note.
        #[arg(long)]
        reason: Option<String>,
    },
    /// Watch the vault and auto-rescan on changes (Ctrl-C to stop).
    Watch {
        /// Debounce window for coalescing rapid saves.
        #[arg(long, default_value_t = 750)]
        debounce_ms: u64,
        /// Embed changes incrementally. Embed builds already do this by
        /// default (flag kept for compatibility; non-embed builds error).
        #[arg(long, default_value_t = false)]
        embed: bool,
        /// Max chunks to embed per reconcile pass (0 = all pending).
        #[arg(long, default_value_t = 0)]
        embed_limit: usize,
        /// Extra exclude patterns (same semantics as .memorignore; in-memory only).
        #[arg(long)]
        exclude: Vec<String>,
    },
    /// Deep consistency check: files vs catalog vs FTS vs vectors vs trash.
    Doctor,
    /// Run the persistent localhost MCP service (Streamable HTTP, warm model).
    Serve {
        /// Bind IP. Loopback only unless --allow-remote with --token.
        #[arg(long, default_value = "127.0.0.1")]
        bind: String,
        /// Port to listen on.
        #[arg(long, default_value_t = 8931)]
        port: u16,
        /// Bearer token (mandatory for non-loopback binds).
        #[arg(long)]
        token: Option<String>,
        /// Explicit opt-in to non-loopback binds (requires --token).
        #[arg(long, default_value_t = false)]
        allow_remote: bool,
        /// Hide + reject the 8 direct note-mutating MCP tools server-side;
        /// memor_checkpoint (structured CAS note path + sync/verify) stays
        /// available.
        #[arg(long, default_value_t = false)]
        read_only: bool,
        /// Stop every running `memor serve` process (any port/vault) and exit
        /// without starting a server. Other serve flags are ignored; no vault
        /// needed. Never touches `memor mcp` or `memor watch`.
        #[arg(long = "end", default_value_t = false)]
        end: bool,
    },
    /// Read a note by vault-relative path.
    Read { path: String },
    /// Read one section by heading substring.
    ReadSection { path: String, heading: String },
    /// List notes (or tombstoned notes with --deleted).
    List {
        #[arg(long, default_value_t = 100)]
        limit: usize,
        /// List deleted notes (tombstones) instead of live notes.
        #[arg(long, default_value_t = false)]
        deleted: bool,
        /// Sort order: "path" (default) or "updated" (most recent first).
        #[arg(long)]
        sort: Option<String>,
        /// Optional comma-separated field projection (e.g. "path,title,updated_at").
        #[arg(long)]
        fields: Option<String>,
        /// Delta cursor: only notes updated after this time (RFC3339 or YYYY-MM-DD, UTC).
        #[arg(long)]
        since: Option<String>,
    },
    /// List notes linking to a path.
    Backlinks { path: String },
    /// Show the operation history (audit log), newest first.
    Audit {
        #[arg(long, default_value_t = 100)]
        limit: usize,
        /// Filter by op (create, update, move, delete, restore, conflict, ...).
        #[arg(long)]
        op: Option<String>,
        /// Delta cursor: only entries created after this time (RFC3339 or YYYY-MM-DD, UTC).
        #[arg(long)]
        since: Option<String>,
        /// Delta cursor: only entries with id greater than this audit id (exact).
        #[arg(long)]
        after_id: Option<i64>,
    },
    /// Drop and rebuild all derived indexes from Markdown files.
    /// Preserves note IDs, revisions, tombstones, audit history, and trash;
    /// snapshots the DB to .memor/backups/ first.
    Rebuild {
        /// Extra exclude patterns (same semantics as .memorignore; in-memory only).
        #[arg(long)]
        exclude: Vec<String>,
    },
    /// Errors-only consistency check (same engine as `doctor`).
    Validate,
    /// Create a note (fails if the path exists).
    Create {
        path: String,
        /// Full content; if omitted, read from stdin.
        /// Leading dashes allowed so front-matter notes work.
        #[arg(long, allow_hyphen_values = true)]
        content: Option<String>,
    },
    /// Update a note. Requires --expected revision/hash (compare-and-swap).
    Update {
        path: String,
        #[arg(long)]
        expected: String,
        /// Full content; if omitted, read from stdin.
        /// Leading dashes allowed so front-matter notes work.
        #[arg(long, allow_hyphen_values = true)]
        content: Option<String>,
        #[arg(long)]
        reason: Option<String>,
    },
    /// Move/rename a note, preserving its stable identity.
    Move { from: String, to: String },
    /// Delete a note to a recoverable tombstone. Requires --expected and --confirm.
    Delete {
        path: String,
        #[arg(long)]
        expected: String,
        #[arg(long)]
        reason: Option<String>,
        /// Explicit confirmation for the destructive delete.
        #[arg(long, default_value_t = false)]
        confirm: bool,
    },
    /// Restore a deleted note.
    Restore { path: String },
    /// Janitor: mark a note as superseded by another (file-canonical front matter).
    Supersede {
        /// Stale note path.
        old: String,
        /// Current note path (must be a different live note).
        #[arg(long)]
        to: String,
        #[arg(long)]
        reason: Option<String>,
    },
    /// Janitor: clear superseded_by (un-stale) via front-matter edit.
    Unsupersede {
        path: String,
        #[arg(long)]
        reason: Option<String>,
    },
    /// Janitor: list merge/dedupe candidate groups (read-only proposal, never merges).
    Duplicates {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Derived graph layer: build edges or show per-layer counts.
    Graph {
        #[command(subcommand)]
        cmd: GraphCmd,
    },
    /// Link approval workflow: propose, accept (writes `## Related`), reject.
    Link {
        #[command(subcommand)]
        cmd: LinkCmd,
    },
    /// Run the MCP server over stdio.
    Mcp {
        /// Hide + reject the 8 direct note-mutating MCP tools server-side;
        /// memor_checkpoint (structured CAS note path + sync/verify) stays
        /// available.
        #[arg(long, default_value_t = false)]
        read_only: bool,
    },
    /// Print the paste-ready agent guidance block (no vault needed).
    Instructions,
}

#[derive(Subcommand)]
enum GraphCmd {
    /// Recompute explicit/lexical edges; add semantic edges when built with
    /// `--features embed` and vectors exist.
    Build,
    /// Print edge counts by layer.
    Status,
}

#[derive(Subcommand)]
enum LinkCmd {
    /// Validate a proposed link without writing anything.
    Propose {
        from: String,
        to: String,
        #[arg(long)]
        reason: String,
    },
    /// Accept a link: append it to the from-note's managed `## Related`
    /// section through the CAS update path.
    Accept {
        from: String,
        to: String,
        #[arg(long)]
        reason: String,
        /// Current revision ID or content hash of the from-note.
        #[arg(long)]
        expected: String,
    },
    /// Reject a link: append it to .memor/link-decisions.jsonl (D7).
    Reject {
        from: String,
        to: String,
        #[arg(long)]
        reason: String,
    },
}

fn vault_root(cli_vault: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(v) = cli_vault {
        return Ok(v);
    }
    Ok(std::env::current_dir()?.join("vault"))
}

#[derive(Subcommand)]
enum VaultsCmd {
    /// List registered vaults.
    List,
    /// Register an initialized vault.
    Add {
        path: PathBuf,
        /// Display name (default: folder name).
        #[arg(long)]
        name: Option<String>,
    },
    /// Remove a vault by id.
    Remove { id: String },
}

fn main() -> Result<()> {
    // The debug-build async future is large (more so with `--features embed`)
    // and can exceed the default Windows main-thread stack before clap even
    // parses `--version`/`--help`. Run the runtime on a thread with a fixed
    // generous stack so startup never depends on future size.
    let worker = std::thread::Builder::new()
        .name("memor-main".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(|| -> Result<()> {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            rt.block_on(async_main())
        })?;
    match worker.join() {
        Ok(result) => result,
        Err(_) => anyhow::bail!("main thread panicked"),
    }
}

async fn async_main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    let session_vault = cli.vault.is_some();
    let root = vault_root(cli.vault)?;

    match cli.cmd {
        Cmd::Init { exclude, verbose } => {
            let v = Vault::open(&root)?;
            let mut s = Store::open(&v)?;
            let report = s.scan_with_excludes(&exclude, verbose)?;
            let fresh = s.freshness()?;
            if fresh.reliable_recall {
                println!(
                    "vault ready at {} ({} notes, {} chunks; processing current, last_intake_at: {})",
                    root.display(),
                    report.changed,
                    report.total_chunks,
                    fresh.last_intake_at.as_deref().unwrap_or("never")
                );
            } else {
                println!(
                    "vault ready at {} ({} notes, {} chunks); index metadata updated; processing incomplete: {} of {} chunks pending embedding; semantic layer {}; last_intake_at: {}; next action: {}",
                    root.display(),
                    report.changed,
                    report.total_chunks,
                    fresh.chunks_pending,
                    fresh.chunks_total,
                    if fresh.semantic_stale {
                        "stale"
                    } else {
                        "current"
                    },
                    fresh.last_intake_at.as_deref().unwrap_or("never"),
                    fresh
                        .next_action
                        .as_deref()
                        .unwrap_or("run `memor checkpoint` or `memor intake`")
                );
            }
            print_skipped(&report, verbose);
            print_git_hint(&root);
        }
        Cmd::Scan { exclude, verbose } => {
            let v = Vault::open_existing(&root)?;
            let mut s = Store::open_existing(&v)?;
            let report = s.scan_with_excludes(&exclude, verbose)?;
            let fresh = s.freshness()?;
            let last = fresh.last_intake_at.as_deref().unwrap_or("never");
            if fresh.reliable_recall {
                println!(
                    "index updated; processing current: {} changed notes, {} total chunks; {} of {} chunks pending embedding; semantic layer current; last_intake_at: {}",
                    report.changed,
                    report.total_chunks,
                    fresh.chunks_pending,
                    fresh.chunks_total,
                    last
                );
            } else {
                println!(
                    "index metadata updated; processing incomplete: {} changed notes, {} total chunks; {} of {} chunks pending embedding; semantic layer {}; last_intake_at: {}; next action: {}",
                    report.changed,
                    report.total_chunks,
                    fresh.chunks_pending,
                    fresh.chunks_total,
                    if fresh.semantic_stale {
                        "stale"
                    } else {
                        "current"
                    },
                    last,
                    fresh
                        .next_action
                        .as_deref()
                        .unwrap_or("run `memor checkpoint` or `memor intake`")
                );
            }
            print_skipped(&report, verbose);
        }
        Cmd::Status => {
            let v = Vault::open_existing(&root)?;
            let s = Store::open_existing(&v)?;
            let st = s.status()?;
            println!("{}", serde_json::to_string_pretty(&st)?);
        }
        Cmd::Orphans {
            json,
            standalone,
            reason,
        } => {
            let v = Vault::open_existing(&root)?;
            let s = Store::open_existing(&v)?;
            if let Some(path) = standalone {
                v.resolve(&path)
                    .with_context(|| format!("invalid path {path}"))?;
                let reason = reason
                    .filter(|r| !r.trim().is_empty())
                    .ok_or_else(|| anyhow::anyhow!("--reason is required with --standalone"))?;
                let decision = s.mark_standalone(&path, &reason)?;
                println!("{}", serde_json::to_string_pretty(&decision)?);
            } else {
                let report = s.orphan_report()?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    println!(
                        "notes: {} \u{00b7} unlinked: {} \u{00b7} chunks embedded: {}/{} \u{00b7} semantic: {}",
                        report.total_notes,
                        report.orphan_total,
                        report.embedded_chunks,
                        report.chunks,
                        if report.semantic_stale {
                            "stale"
                        } else {
                            "current"
                        }
                    );
                    for key in [
                        "pending",
                        "no_candidate",
                        "candidate",
                        "rejected",
                        "standalone",
                    ] {
                        println!("  {key}: {}", report.states.get(key).copied().unwrap_or(0));
                    }
                    for n in &report.notes {
                        println!("{}\t{}\t{}", n.state, n.path, n.why);
                    }
                }
            }
        }
        Cmd::Search {
            query,
            limit,
            mode,
            per_note,
        } => {
            let v = Vault::open_existing(&root)?;
            let s = Store::open_existing(&v)?;
            let freshness = s.freshness()?;
            let hits = run_search(&s, &query, limit.min(50), &mode, per_note)?;
            let resp = memor::retrieval::SearchResponse { freshness, hits };
            println!("{}", serde_json::to_string_pretty(&resp)?);
        }
        Cmd::Context { query, limit } => {
            let v = Vault::open_existing(&root)?;
            let s = Store::open_existing(&v)?;
            let hits = run_search(&s, &query, limit.min(20), "hybrid", 2)?;
            let pack = memor::retrieval::assemble_context(&s, hits)?;
            println!("{}", serde_json::to_string_pretty(&pack)?);
        }
        Cmd::Embed { limit } => {
            // Gate before any feature logic so both builds refuse an
            // uninitialized vault identically.
            {
                let gv = Vault::open_existing(&root)?;
                Store::open_existing(&gv)?;
            }
            #[cfg(feature = "embed")]
            {
                let v = Vault::open_existing(&root)?;
                let mut s = Store::open_existing(&v)?;
                let mut e = memor::embed::fastembed_provider::BgeSmallEmbedder::load()?;
                // Loop in 1000-chunk batches until nothing is pending (or the
                // optional budget is consumed). Progress goes to stderr so the
                // final JSON on stdout stays machine-readable.
                let total = s.vec_pending_count()?;
                let mut done = 0usize;
                let started = std::time::Instant::now();
                loop {
                    let remaining = limit.map(|b| b.saturating_sub(done)).unwrap_or(usize::MAX);
                    if remaining == 0 {
                        break;
                    }
                    let n = s.embed_pending(&mut e, 1000.min(remaining))?;
                    if n == 0 {
                        // No progress while chunks are still pending: stop
                        // instead of spinning forever on a stuck provider.
                        if s.vec_pending_count()? > 0 {
                            eprintln!("embed stalled: {done}/{total} embedded, stopping");
                        }
                        break;
                    }
                    done += n;
                    eprintln!(
                        "embed progress: {done}/{total} (eta {})",
                        fmt_eta(started, done, total)
                    );
                }
                // Fold semantic-edge refresh into embed so callers do not
                // need a separate `graph build` before new notes join their
                // semantic clusters.
                let semantic_edges = s.rebuild_semantic_edges()?;
                s.build_communities()?;
                s.bump_graph_version()?;
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "embedded": done,
                        "vectors": s.vec_count()?,
                        "model": e.model_id(),
                        "semantic_edges": semantic_edges,
                    }))?
                );
            }
            #[cfg(not(feature = "embed"))]
            {
                let _ = limit;
                anyhow::bail!("embed support not compiled in; rebuild with --features embed");
            }
        }
        Cmd::Intake => {
            let v = Vault::open_existing(&root)?;
            let mut s = Store::open_existing(&v)?;
            let owner = acquire_cli_intake_lease(&mut s, "cli-intake")?;
            let result = run_intake_unbounded(&mut s, Some(&owner));
            let released = s.release_intake_lease(&owner);
            let report = result?;
            released?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            if !report.completed {
                anyhow::bail!(
                    "intake incomplete: {}",
                    report.stop_reason.as_deref().unwrap_or("unknown")
                );
            }
        }
        Cmd::Checkpoint {
            path,
            content,
            expected,
            commit,
            branch,
            summary,
            verification,
            follow_up,
            reason,
        } => {
            let v = Vault::open_existing(&root)?;
            let mut s = Store::open_existing(&v)?;
            let has_note_payload = content.is_some()
                || expected.is_some()
                || commit.is_some()
                || branch.is_some()
                || summary.is_some()
                || verification.is_some()
                || follow_up.iter().any(|f| !f.trim().is_empty());
            if path.is_none() && has_note_payload {
                anyhow::bail!(
                    "path is required when writing a checkpoint note (omit note fields for sync + verify only)"
                );
            }
            if let Some(path) = path.as_deref() {
                v.resolve(path)
                    .with_context(|| format!("invalid path {path}"))?;
                let existing = s.read_note_by_path(path)?;
                if existing.is_some() && expected.is_none() {
                    anyhow::bail!(
                        "note exists: {path} \u{2014} --expected revision/hash is required to update a checkpoint note"
                    );
                }
            }
            let owner = acquire_cli_intake_lease(&mut s, "cli-checkpoint")?;
            let inner = (|| -> Result<(bool, serde_json::Value)> {
                let mut note_json = serde_json::Value::Null;
                if let Some(path) = path.as_deref() {
                    let date = chrono::Utc::now().format("%Y-%m-%d").to_string();
                    let note_content = match content.as_deref() {
                        Some("-") => read_stdin()?,
                        Some(c) => c.to_string(),
                        None => memor::store::render_checkpoint_note(
                            &date,
                            reason.as_deref(),
                            commit.as_deref(),
                            branch.as_deref(),
                            summary.as_deref(),
                            verification.as_deref(),
                            &follow_up,
                        ),
                    };
                    let existing = s.read_note_by_path(path)?;
                    let (action, note) = if existing.is_some() {
                        let Some(expected) = expected.as_deref() else {
                            anyhow::bail!(
                                "note exists: {path} \u{2014} --expected revision/hash is required to update a checkpoint note"
                            );
                        };
                        (
                            "updated",
                            s.update_note(path, &note_content, expected, reason.as_deref())?,
                        )
                    } else {
                        ("created", s.create_note(path, &note_content)?)
                    };
                    note_json = serde_json::json!({"action": action, "note": note});
                }

                let report = run_intake_unbounded(&mut s, Some(&owner))?;
                let ok = report.status.chunks_pending == 0 && !report.status.semantic_stale;
                let freshness = report.status.freshness.clone();
                let status_summary = report.status.summary.clone();
                let payload = serde_json::json!({
                    "ok": ok,
                    "checked_at": chrono::Utc::now().to_rfc3339(),
                    "note": note_json,
                    "intake": {
                        "completed": report.completed,
                        "stop_reason": report.stop_reason,
                        "changed_notes": report.changed_notes,
                        "embedded_chunks": report.embedded_chunks,
                        "pending_before": report.pending_before,
                        "pending_after": report.pending_after,
                        "next_action": report.next_action,
                        "semantic_edges": report.semantic_edges,
                        "communities": report.communities,
                    },
                    "freshness": freshness,
                    "summary": status_summary,
                    "status": report.status,
                });
                Ok((ok, payload))
            })();
            let released = s.release_intake_lease(&owner);
            let (ok, payload) = inner?;
            released?;
            println!("{}", serde_json::to_string_pretty(&payload)?);
            if !ok {
                let blockers = payload["summary"]["blockers"]
                    .as_array()
                    .map(|b| {
                        b.iter()
                            .filter_map(|x| x.as_str())
                            .collect::<Vec<_>>()
                            .join("; ")
                    })
                    .unwrap_or_default();
                anyhow::bail!("checkpoint incomplete: {blockers}");
            }
        }
        Cmd::Read { path } => {
            let v = Vault::open_existing(&root)?;
            v.resolve(&path)
                .with_context(|| format!("invalid path {path}"))?;
            // Read goes through the store so symlinks are refused, not followed.
            let s = Store::open_existing(&v)?;
            let text = s
                .read_note_text(&path)
                .with_context(|| format!("cannot read {path}"))?;
            print!("{text}");
        }
        Cmd::ReadSection { path, heading } => {
            let v = Vault::open_existing(&root)?;
            v.resolve(&path)
                .with_context(|| format!("invalid path {path}"))?;
            let s = Store::open_existing(&v)?;
            match s.read_section(&path, &heading)? {
                Some(t) => print!("{t}"),
                None => anyhow::bail!("section not found: {path} # {heading}"),
            }
        }
        Cmd::Backlinks { path } => {
            let v = Vault::open_existing(&root)?;
            v.resolve(&path)
                .with_context(|| format!("invalid path {path}"))?;
            let s = Store::open_existing(&v)?;
            let bl = s.backlinks(&path)?;
            println!("{}", serde_json::to_string_pretty(&bl)?);
        }
        Cmd::Audit {
            limit,
            op,
            since,
            after_id,
        } => {
            let v = Vault::open_existing(&root)?;
            let s = Store::open_existing(&v)?;
            let since = match since.as_deref() {
                Some(raw) => Some(memor::store::normalize_since(raw)?),
                None => None,
            };
            let entries =
                s.audit_log_filtered(limit.min(1000), op.as_deref(), since.as_deref(), after_id)?;
            println!("{}", serde_json::to_string_pretty(&entries)?);
        }
        Cmd::List {
            limit,
            deleted,
            sort,
            fields,
            since,
        } => {
            let v = Vault::open_existing(&root)?;
            let s = Store::open_existing(&v)?;
            if deleted {
                if since.is_some() {
                    anyhow::bail!("--since is only supported for live notes (not --deleted)");
                }
                let notes = s.list_deleted(limit.min(1000))?;
                println!("{}", serde_json::to_string_pretty(&notes)?);
            } else {
                let sort = NotesSort::parse(sort.as_deref())?;
                let since = match since.as_deref() {
                    Some(raw) => Some(memor::store::normalize_since(raw)?),
                    None => None,
                };
                let notes = s.list_notes_sorted_since(limit.min(1000), sort, since.as_deref())?;
                if let Some(fields) = fields.as_deref() {
                    let wanted: Vec<String> = fields
                        .split(',')
                        .map(|x| x.trim().to_ascii_lowercase())
                        .filter(|x| !x.is_empty())
                        .collect();
                    let projected: Vec<serde_json::Value> = notes
                        .iter()
                        .map(|n| {
                            let full = serde_json::to_value(n).unwrap_or(serde_json::Value::Null);
                            if wanted.is_empty() {
                                return full;
                            }
                            if let serde_json::Value::Object(obj) = &full {
                                let mut map = serde_json::Map::new();
                                for f in &wanted {
                                    if let Some(v) = obj.get(f) {
                                        map.insert(f.clone(), v.clone());
                                    }
                                }
                                if !map.is_empty() {
                                    return serde_json::Value::Object(map);
                                }
                            }
                            full
                        })
                        .collect();
                    println!("{}", serde_json::to_string_pretty(&projected)?);
                } else {
                    println!("{}", serde_json::to_string_pretty(&notes)?);
                }
            }
        }
        Cmd::Rebuild { exclude } => {
            let v = Vault::open_existing(&root)?;
            let mut s = Store::open_existing(&v)?;
            let report = s.rebuild_with_excludes(&exclude, false)?;
            println!(
                "rebuild complete: {} notes, {} chunks ({} re-chunked, identity and history preserved)",
                report.changed, report.total_chunks, report.rechunked
            );
            if let Some(snap) = &report.snapshot {
                println!("snapshot: {}", snap.display());
            }
            print_skipped(&report, false);
        }
        Cmd::Graph { cmd } => {
            let v = Vault::open_existing(&root)?;
            let mut s = Store::open_existing(&v)?;
            match cmd {
                GraphCmd::Build => {
                    let structural = s.rebuild_graph_edges()?;
                    #[cfg(feature = "embed")]
                    let semantic = s.rebuild_semantic_edges()?;
                    #[cfg(not(feature = "embed"))]
                    let semantic = {
                        println!("semantic layer skipped: rebuild with --features embed");
                        0usize
                    };
                    s.apply_link_decisions()?;
                    let communities = s.build_communities()?;
                    println!(
                        "graph build: {structural} explicit/lexical edges, {semantic} semantic edges, {communities} community rows"
                    );
                }
                GraphCmd::Status => {
                    for (layer, count) in s.graph_layer_counts()? {
                        println!("{layer}\t{count}");
                    }
                    println!("communities\t{}", s.community_count()?);
                }
            }
        }
        Cmd::Link { cmd } => {
            let v = Vault::open_existing(&root)?;
            let mut s = Store::open_existing(&v)?;
            match cmd {
                LinkCmd::Propose { from, to, reason } => {
                    let proposal = s.propose_link(&from, &to, &reason)?;
                    println!("{}", serde_json::to_string_pretty(&proposal)?);
                }
                LinkCmd::Accept {
                    from,
                    to,
                    reason,
                    expected,
                } => {
                    let note = s.accept_link(&from, &to, &reason, &expected)?;
                    println!("accepted: {from} -> {to} (revision {})", note.revision_id);
                }
                LinkCmd::Reject { from, to, reason } => {
                    let decision = s.reject_link(&from, &to, &reason)?;
                    println!(
                        "rejected: {} -> {} at {}",
                        decision.from, decision.to, decision.at
                    );
                }
            }
        }
        Cmd::Validate => {
            // Errors-only view of `doctor` (severity == "error" fails).
            let v = Vault::open_existing(&root)?;
            let s = Store::open_existing(&v)?;
            let report = s.doctor()?;
            let errors: Vec<_> = report
                .issues
                .into_iter()
                .filter(|i| i.severity == "error")
                .collect();
            let ok = errors.is_empty();
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "ok": ok,
                    "error_count": errors.len(),
                    "errors": errors,
                }))?
            );
            if !ok {
                anyhow::bail!("validate found {} error(s)", errors.len());
            }
        }
        Cmd::Mcp { read_only } => {
            // Fail fast on a missing/uninitialized vault instead of
            // serving tools that would all refuse anyway.
            {
                let v = Vault::open_existing(&root)?;
                let _gate = Store::open_existing(&v)?;
            }
            use memor::mcp::MemorService;
            use rmcp::{ServiceExt, transport::stdio};

            let service = MemorService::new(root).with_read_only(read_only);
            let server = service.serve(stdio()).await?;
            server.waiting().await?;
        }
        Cmd::Instructions => {
            // No vault needed: the block carries no project facts.
            print!("{}", memor::mcp::AGENT_INSTRUCTIONS);
        }
        Cmd::Create { path, content } => {
            let v = Vault::open_existing(&root)?;
            v.resolve(&path)
                .with_context(|| format!("invalid path {path}"))?;
            let content = match content {
                Some(c) => c,
                None => read_stdin()?,
            };
            let mut s = Store::open_existing(&v)?;
            let note = s.create_note(&path, &content)?;
            println!("{}", serde_json::to_string_pretty(&note)?);
        }
        Cmd::Update {
            path,
            expected,
            content,
            reason,
        } => {
            let v = Vault::open_existing(&root)?;
            v.resolve(&path)
                .with_context(|| format!("invalid path {path}"))?;
            let content = match content {
                Some(c) => c,
                None => read_stdin()?,
            };
            let mut s = Store::open_existing(&v)?;
            let note = s.update_note(&path, &content, &expected, reason.as_deref())?;
            println!("{}", serde_json::to_string_pretty(&note)?);
        }
        Cmd::Move { from, to } => {
            let v = Vault::open_existing(&root)?;
            v.resolve(&from)
                .with_context(|| format!("invalid path {from}"))?;
            v.resolve(&to)
                .with_context(|| format!("invalid path {to}"))?;
            let mut s = Store::open_existing(&v)?;
            let note = s.move_note(&from, &to)?;
            println!("{}", serde_json::to_string_pretty(&note)?);
        }
        Cmd::Delete {
            path,
            expected,
            reason,
            confirm,
        } => {
            let v = Vault::open_existing(&root)?;
            v.resolve(&path)
                .with_context(|| format!("invalid path {path}"))?;
            let mut s = Store::open_existing(&v)?;
            let tomb = s.delete_note(&path, &expected, confirm, reason.as_deref())?;
            println!("{}", serde_json::to_string_pretty(&tomb)?);
        }
        Cmd::Restore { path } => {
            let v = Vault::open_existing(&root)?;
            v.resolve(&path)
                .with_context(|| format!("invalid path {path}"))?;
            let mut s = Store::open_existing(&v)?;
            let note = s.restore_note(&path)?;
            println!("{}", serde_json::to_string_pretty(&note)?);
        }
        Cmd::Supersede { old, to, reason } => {
            let v = Vault::open_existing(&root)?;
            v.resolve(&old)
                .with_context(|| format!("invalid path {old}"))?;
            v.resolve(&to)
                .with_context(|| format!("invalid path {to}"))?;
            let mut s = Store::open_existing(&v)?;
            let note = s.supersede_note(&old, &to, reason.as_deref())?;
            println!("{}", serde_json::to_string_pretty(&note)?);
        }
        Cmd::Unsupersede { path, reason } => {
            let v = Vault::open_existing(&root)?;
            v.resolve(&path)
                .with_context(|| format!("invalid path {path}"))?;
            let mut s = Store::open_existing(&v)?;
            let note = s.unsupersede_note(&path, reason.as_deref())?;
            println!("{}", serde_json::to_string_pretty(&note)?);
        }
        Cmd::Duplicates { limit } => {
            let v = Vault::open_existing(&root)?;
            let s = Store::open_existing(&v)?;
            let clusters = s.duplicate_clusters(limit.min(100))?;
            println!("{}", serde_json::to_string_pretty(&clusters)?);
        }
        Cmd::Watch {
            debounce_ms,
            embed,
            embed_limit,
            exclude,
        } => {
            #[cfg(not(feature = "embed"))]
            if embed {
                anyhow::bail!("--embed needs the embed build; rebuild with --features embed");
            }
            #[cfg(feature = "embed")]
            let embed = {
                let _ = embed;
                true
            };
            memor::watch::watch_loop(
                root,
                memor::watch::WatchConfig {
                    debounce: std::time::Duration::from_millis(debounce_ms),
                    embed,
                    embed_limit,
                    exclude,
                },
            )?;
        }
        Cmd::Doctor => {
            let v = Vault::open_existing(&root)?;
            let s = Store::open_existing(&v)?;
            let report = s.doctor()?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            if !report.ok {
                anyhow::bail!("doctor found errors");
            }
        }
        Cmd::Serve {
            bind,
            port,
            token,
            allow_remote,
            read_only,
            end,
        } => {
            if end {
                // Stop path deliberately runs before any vault/registry/bind
                // work: it must succeed from any cwd, with no vault at all.
                let stopped = memor::service::stop_all_serve_processes()?;
                if stopped.is_empty() {
                    println!("no running `memor serve` process found");
                } else {
                    for pid in stopped {
                        println!("stopped memor serve (PID {pid})");
                    }
                }
                return Ok(());
            }
            let cfg = memor::service::ServeConfig {
                bind_ip: bind,
                port,
                token,
                allow_remote,
                read_only,
            };
            let reg_path = memor::vaults::registry_path(cli.registry.as_deref())?;
            let reg = memor::vaults::load(&reg_path)?;
            let mut set = memor::vaults::VaultSet::from_registry(&reg);
            if session_vault {
                let id = set.ensure(&root);
                set.primary = id;
            } else if set.entries.is_empty() {
                set.ensure(&root);
            }
            let primary = set
                .primary_entry()
                .map(|e| e.path.clone())
                .unwrap_or_else(|| root.clone());
            memor::service::serve_http(primary, &cfg, set).await?;
        }
        Cmd::Vaults { cmd } => {
            let path = memor::vaults::registry_path(cli.registry.as_deref())?;
            let mut reg = memor::vaults::load(&path)?;
            match cmd {
                VaultsCmd::List => {
                    let vaults: Vec<serde_json::Value> = reg
                        .vaults
                        .iter()
                        .map(|e| {
                            serde_json::json!({
                                "id": e.id,
                                "name": e.name,
                                "path": e.path.display().to_string(),
                                "available": memor::vaults::available(&e.path),
                            })
                        })
                        .collect();
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "registry": path.display().to_string(),
                            "primary": reg.primary,
                            "vaults": vaults,
                        }))?
                    );
                }
                VaultsCmd::Add { path: vpath, name } => {
                    if !memor::vaults::available(&vpath) {
                        anyhow::bail!(
                            "not an initialized vault (no .memor/memor.db): {}",
                            vpath.display()
                        );
                    }
                    let id = memor::vaults::add(&mut reg, &vpath, name.as_deref())?;
                    memor::vaults::save(&path, &reg)?;
                    println!("registered {id} -> {}", vpath.display());
                }
                VaultsCmd::Remove { id } => {
                    if !memor::vaults::remove(&mut reg, &id) {
                        anyhow::bail!("no vault with id {id}");
                    }
                    memor::vaults::save(&path, &reg)?;
                    println!("removed {id}");
                }
            }
        }
    }
    Ok(())
}

fn acquire_cli_intake_lease(s: &mut Store, scope: &str) -> Result<String> {
    let owner = memor::store::intake_owner(scope);
    if !s.try_acquire_intake_lease(&owner, memor::store::INTAKE_LEASE_TTL_MS)? {
        let fresh = s.freshness()?;
        let lease = s.intake_lease_info(memor::store::INTAKE_LEASE_TTL_MS)?;
        anyhow::bail!(
            "another intake worker is already processing this vault (pending chunks: {}, owner: {}); wait for it or check status instead of starting another",
            fresh.chunks_pending,
            lease
                .map(|l| l.owner)
                .unwrap_or_else(|| "unknown".to_string())
        );
    }
    Ok(owner)
}

fn run_intake_unbounded(
    s: &mut Store,
    lease_owner: Option<&str>,
) -> Result<memor::store::IntakeReport> {
    #[cfg(feature = "embed")]
    {
        let mut e = memor::embed::fastembed_provider::BgeSmallEmbedder::load()?;
        s.intake_bounded(&mut e, None, None, lease_owner)
    }
    #[cfg(not(feature = "embed"))]
    {
        let _ = lease_owner;
        s.intake()
    }
}

fn read_stdin() -> Result<String> {
    use std::io::Read;
    let mut buf = String::new();
    std::io::stdin().read_to_string(&mut buf)?;
    Ok(buf)
}

/// Skipped-file report shared by init/scan/rebuild: counts by reason, a few
/// lines. Full paths only with `--verbose`. Silent when nothing was skipped
/// and nothing was purged.
fn print_skipped(report: &memor::store::ScanReport, verbose: bool) {
    let s = &report.skipped;
    if s.total() == 0 && report.excluded_purged == 0 {
        return;
    }
    let mut exts: Vec<String> = s
        .top_extensions(5)
        .into_iter()
        .map(|(ext, n)| format!("{ext} {n}"))
        .collect();
    let folded: usize = s.non_markdown.values().sum::<usize>()
        - s.top_extensions(5)
            .into_iter()
            .map(|(_, n)| n)
            .sum::<usize>();
    if folded > 0 {
        exts.push(format!("other {folded}"));
    }
    let dirs = if s.excluded_dir_names.is_empty() {
        String::new()
    } else {
        format!(" [{}]", s.excluded_dir_names.join(", "))
    };
    println!(
        "skipped: {} (excluded dirs {}{}, excluded files {}, non-markdown {} [{}], symlink {})",
        s.total(),
        s.excluded_dirs,
        dirs,
        s.excluded_files,
        s.non_markdown.values().sum::<usize>(),
        exts.join(", "),
        s.symlinks,
    );
    if report.excluded_purged > 0 {
        println!(
            "purged {} newly-excluded note(s) from the index (files untouched)",
            report.excluded_purged
        );
    }
    if verbose {
        for p in &report.skipped_paths {
            println!("  skipped: {p}");
        }
    }
}

/// Format a rough ETA for the embed loop from elapsed time and progress.
/// Returns "?" until the first batch completes (no rate to extrapolate).
#[cfg(feature = "embed")]
fn fmt_eta(started: std::time::Instant, done: usize, total: usize) -> String {
    if done == 0 || total == 0 || done >= total {
        return "0s".to_string();
    }
    let elapsed = started.elapsed().as_secs_f64();
    if elapsed <= 0.0 {
        return "?".to_string();
    }
    let mut secs = (elapsed * (total - done) as f64 / done as f64).round() as u64;
    if secs < 60 {
        return format!("{secs}s");
    }
    let mins = secs / 60;
    secs %= 60;
    if mins < 60 {
        return format!("{mins}m{secs:02}s");
    }
    format!("{}h{:02}m", mins / 60, mins % 60)
}

/// One-line `.memor/` gitignore hint on init. Print only: memor never writes
/// the project's `.gitignore` or any other project file.
fn print_git_hint(root: &std::path::Path) {
    if !root.join(".git").is_dir() {
        return;
    }
    let ignored = std::fs::read_to_string(root.join(".gitignore"))
        .map(|g| {
            g.lines().any(|l| {
                let t = l.trim().trim_start_matches('/');
                t == ".memor" || t == ".memor/" || t.starts_with(".memor/")
            })
        })
        .unwrap_or(false);
    if ignored {
        return;
    }
    println!(
        "hint: vault is inside a git repo and .memor/ is not ignored — add \".memor/\" to .gitignore (memor never writes it for you); or scope to a subfolder with --vault ./docs"
    );
}

/// Search in the requested mode: fts, vector, or hybrid.
/// Vector mode requires the embed build plus an embedded vault.
/// All modes shape results (identical-chunk collapse, per-note cap) over an
/// over-fetched candidate pool; `per_note == 0` disables the cap.
fn run_search(
    s: &Store,
    query: &str,
    limit: usize,
    mode: &str,
    per_note: usize,
) -> Result<Vec<memor::retrieval::Hit>> {
    #[cfg(feature = "embed")]
    {
        if mode == "vector" {
            if s.vec_count().unwrap_or(0) == 0 {
                anyhow::bail!(
                    "no vectors indexed; run `{} embed` first",
                    env!("CARGO_BIN_NAME")
                );
            }
            let mut e = memor::embed::fastembed_provider::BgeSmallEmbedder::load()?;
            let qv = memor::embed::EmbeddingProvider::embed_query(&mut e, query)?;
            let pool = memor::retrieval::candidate_pool(limit);
            return Ok(memor::retrieval::shape_results(
                s,
                s.vector_search_hits(&qv, pool)?,
                limit,
                per_note,
            ));
        }
        if mode == "fts" {
            return memor::retrieval::hybrid_search(s, query, None, limit, per_note);
        }
        if s.vec_count().unwrap_or(0) > 0 {
            match memor::embed::fastembed_provider::BgeSmallEmbedder::load() {
                Ok(mut e) => {
                    return memor::retrieval::hybrid_search(
                        s,
                        query,
                        Some(&mut e),
                        limit,
                        per_note,
                    );
                }
                Err(err) => eprintln!("embedder unavailable, FTS-only: {err:#}"),
            }
        }
        memor::retrieval::hybrid_search(s, query, None, limit, per_note)
    }
    #[cfg(not(feature = "embed"))]
    {
        if mode == "vector" {
            anyhow::bail!("vector mode needs --features embed; use fts or hybrid");
        }
        memor::retrieval::hybrid_search(s, query, None, limit, per_note)
    }
}
