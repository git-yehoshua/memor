//! `memor` CLI: init/scan/status/search/read/rebuild/validate + safe CRUD + mcp.
//!
//! The CLI is built before MCP becomes the main test interface so indexing,
//! retrieval, revisions, and recovery can be tested without an LLM.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
#[cfg(feature = "embed")]
use memor::embed::EmbeddingProvider;
use memor::{Store, Vault};
use std::path::PathBuf;

// Binary name is defined once: the `[[bin]] name` in Cargo.toml, surfaced
// here via `env!("CARGO_BIN_NAME")` (used in the `command(name = ...)`
// attribute and in error strings below) so a future rename stays a one-line
// change in Cargo.toml. (The `store.rs` doctor strings are lib code where
// `CARGO_BIN_NAME` is unavailable, so they use the literal `memor embed`
// kept in sync with Cargo.toml.)

#[derive(Parser)]
#[command(name = env!("CARGO_BIN_NAME"), version, about = "Local-first Markdown second brain")]
struct Cli {
    /// Vault root (or set MEMOR_VAULT).
    #[arg(long, env = "MEMOR_VAULT", global = true)]
    vault: Option<PathBuf>,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Create/open a vault and build the index.
    Init,
    /// Rescan changed Markdown files.
    Scan,
    /// Show note/chunk/revision counts.
    Status,
    /// Hybrid search (FTS5 + vectors when embedded) with citations.
    Search {
        query: String,
        #[arg(long, default_value_t = 10)]
        limit: usize,
        /// Retrieval mode: fts, vector, or hybrid (default). Vector needs --features embed + embedded vault.
        #[arg(long, default_value = "hybrid")]
        mode: String,
    },
    /// Embed unembedded chunks with local BGE-small (needs --features embed).
    Embed {
        #[arg(long, default_value_t = 1000)]
        limit: usize,
    },
    /// Watch the vault and auto-rescan on changes (Ctrl-C to stop).
    Watch {
        /// Debounce window for coalescing rapid saves.
        #[arg(long, default_value_t = 750)]
        debounce_ms: u64,
        /// Keep a warm embedder and incrementally embed changes (embed build).
        #[arg(long, default_value_t = false)]
        embed: bool,
        #[arg(long, default_value_t = 1000)]
        embed_limit: usize,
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
        /// Hide + reject the 5 mutating MCP tools server-side.
        #[arg(long, default_value_t = false)]
        read_only: bool,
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
    },
    /// Drop and rebuild all derived indexes from Markdown files.
    Rebuild,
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
    /// Run the MCP server over stdio.
    Mcp {
        /// Hide + reject the 5 mutating MCP tools server-side.
        #[arg(long, default_value_t = false)]
        read_only: bool,
    },
}

fn vault_root(cli_vault: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(v) = cli_vault {
        return Ok(v);
    }
    Ok(std::env::current_dir()?.join("vault"))
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    let root = vault_root(cli.vault)?;

    match cli.cmd {
        Cmd::Init => {
            let v = Vault::open(&root)?;
            let mut s = Store::open(&v)?;
            let (notes, chunks) = s.scan()?;
            println!(
                "vault ready at {} ({notes} notes, {chunks} chunks)",
                root.display()
            );
        }
        Cmd::Scan => {
            let v = Vault::open(&root)?;
            let mut s = Store::open(&v)?;
            let (notes, chunks) = s.scan()?;
            println!("scan complete: {notes} changed notes, {chunks} total chunks");
        }
        Cmd::Status => {
            let v = Vault::open(&root)?;
            let s = Store::open(&v)?;
            let st = s.status()?;
            println!("{}", serde_json::to_string_pretty(&st)?);
        }
        Cmd::Search { query, limit, mode } => {
            let v = Vault::open(&root)?;
            let s = Store::open(&v)?;
            let hits = run_search(&s, &query, limit.min(50), &mode)?;
            println!("{}", serde_json::to_string_pretty(&hits)?);
        }
        Cmd::Embed { limit } => {
            #[cfg(feature = "embed")]
            {
                let v = Vault::open(&root)?;
                let mut s = Store::open(&v)?;
                let mut e = memor::embed::fastembed_provider::BgeSmallEmbedder::load()?;
                let n = s.embed_pending(&mut e, limit)?;
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "embedded": n,
                        "vectors": s.vec_count()?,
                        "model": e.model_id(),
                    }))?
                );
            }
            #[cfg(not(feature = "embed"))]
            {
                let _ = limit;
                anyhow::bail!("embed support not compiled in; rebuild with --features embed");
            }
        }
        Cmd::Read { path } => {
            let v = Vault::open(&root)?;
            v.resolve(&path)
                .with_context(|| format!("invalid path {path}"))?;
            // Read goes through the store so symlinks are refused, not followed.
            let s = Store::open(&v)?;
            let text = s
                .read_note_text(&path)
                .with_context(|| format!("cannot read {path}"))?;
            print!("{text}");
        }
        Cmd::ReadSection { path, heading } => {
            let v = Vault::open(&root)?;
            v.resolve(&path)
                .with_context(|| format!("invalid path {path}"))?;
            let s = Store::open(&v)?;
            match s.read_section(&path, &heading)? {
                Some(t) => print!("{t}"),
                None => anyhow::bail!("section not found: {path} # {heading}"),
            }
        }
        Cmd::Backlinks { path } => {
            let v = Vault::open(&root)?;
            v.resolve(&path)
                .with_context(|| format!("invalid path {path}"))?;
            let s = Store::open(&v)?;
            let bl = s.backlinks(&path)?;
            println!("{}", serde_json::to_string_pretty(&bl)?);
        }
        Cmd::Audit { limit, op } => {
            let v = Vault::open(&root)?;
            let s = Store::open(&v)?;
            let entries = s.audit_log(limit.min(1000), op.as_deref())?;
            println!("{}", serde_json::to_string_pretty(&entries)?);
        }
        Cmd::List { limit, deleted } => {
            let v = Vault::open(&root)?;
            let s = Store::open(&v)?;
            if deleted {
                let notes = s.list_deleted(limit.min(1000))?;
                println!("{}", serde_json::to_string_pretty(&notes)?);
            } else {
                let notes = s.list_notes(limit.min(1000))?;
                println!("{}", serde_json::to_string_pretty(&notes)?);
            }
        }
        Cmd::Rebuild => {
            let v = Vault::open(&root)?;
            let mut s = Store::open(&v)?;
            let (notes, chunks) = s.rebuild()?;
            println!("rebuild complete: {notes} notes, {chunks} chunks");
        }
        Cmd::Validate => {
            // Errors-only view of `doctor` (severity == "error" fails).
            let v = Vault::open(&root)?;
            let s = Store::open(&v)?;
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
            use memor::mcp::MemorService;
            use rmcp::{ServiceExt, transport::stdio};

            let service = MemorService::new(root).with_read_only(read_only);
            let server = service.serve(stdio()).await?;
            server.waiting().await?;
        }
        Cmd::Create { path, content } => {
            let v = Vault::open(&root)?;
            v.resolve(&path)
                .with_context(|| format!("invalid path {path}"))?;
            let content = match content {
                Some(c) => c,
                None => read_stdin()?,
            };
            let mut s = Store::open(&v)?;
            let note = s.create_note(&path, &content)?;
            println!("{}", serde_json::to_string_pretty(&note)?);
        }
        Cmd::Update {
            path,
            expected,
            content,
            reason,
        } => {
            let v = Vault::open(&root)?;
            v.resolve(&path)
                .with_context(|| format!("invalid path {path}"))?;
            let content = match content {
                Some(c) => c,
                None => read_stdin()?,
            };
            let mut s = Store::open(&v)?;
            let note = s.update_note(&path, &content, &expected, reason.as_deref())?;
            println!("{}", serde_json::to_string_pretty(&note)?);
        }
        Cmd::Move { from, to } => {
            let v = Vault::open(&root)?;
            v.resolve(&from)
                .with_context(|| format!("invalid path {from}"))?;
            v.resolve(&to)
                .with_context(|| format!("invalid path {to}"))?;
            let mut s = Store::open(&v)?;
            let note = s.move_note(&from, &to)?;
            println!("{}", serde_json::to_string_pretty(&note)?);
        }
        Cmd::Delete {
            path,
            expected,
            reason,
            confirm,
        } => {
            let v = Vault::open(&root)?;
            v.resolve(&path)
                .with_context(|| format!("invalid path {path}"))?;
            let mut s = Store::open(&v)?;
            let tomb = s.delete_note(&path, &expected, confirm, reason.as_deref())?;
            println!("{}", serde_json::to_string_pretty(&tomb)?);
        }
        Cmd::Restore { path } => {
            let v = Vault::open(&root)?;
            v.resolve(&path)
                .with_context(|| format!("invalid path {path}"))?;
            let mut s = Store::open(&v)?;
            let note = s.restore_note(&path)?;
            println!("{}", serde_json::to_string_pretty(&note)?);
        }
        Cmd::Watch {
            debounce_ms,
            embed,
            embed_limit,
        } => {
            #[cfg(not(feature = "embed"))]
            if embed {
                anyhow::bail!("--embed needs the embed build; rebuild with --features embed");
            }
            memor::watch::watch_loop(
                root,
                memor::watch::WatchConfig {
                    debounce: std::time::Duration::from_millis(debounce_ms),
                    embed,
                    embed_limit,
                },
            )?;
        }
        Cmd::Doctor => {
            let v = Vault::open(&root)?;
            let s = Store::open(&v)?;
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
        } => {
            let cfg = memor::service::ServeConfig {
                bind_ip: bind,
                port,
                token,
                allow_remote,
                read_only,
            };
            memor::service::serve_http(root, &cfg).await?;
        }
    }
    Ok(())
}

fn read_stdin() -> Result<String> {
    use std::io::Read;
    let mut buf = String::new();
    std::io::stdin().read_to_string(&mut buf)?;
    Ok(buf)
}

/// Search in the requested mode: fts, vector, or hybrid.
/// Vector mode requires the embed build plus an embedded vault.
fn run_search(
    s: &Store,
    query: &str,
    limit: usize,
    mode: &str,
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
            return s.vector_search_hits(&qv, limit);
        }
        if mode == "fts" {
            return memor::retrieval::hybrid_search(s, query, None, limit);
        }
        if s.vec_count().unwrap_or(0) > 0 {
            match memor::embed::fastembed_provider::BgeSmallEmbedder::load() {
                Ok(mut e) => {
                    return memor::retrieval::hybrid_search(s, query, Some(&mut e), limit);
                }
                Err(err) => eprintln!("embedder unavailable, FTS-only: {err:#}"),
            }
        }
        memor::retrieval::hybrid_search(s, query, None, limit)
    }
    #[cfg(not(feature = "embed"))]
    {
        if mode == "vector" {
            anyhow::bail!("vector mode needs --features embed; use fts or hybrid");
        }
        memor::retrieval::hybrid_search(s, query, None, limit)
    }
}
