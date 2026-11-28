//! MCP server (stdio first) exposing the vault to agents.
//!
//! Domain logic lives in `store`/`retrieval`; this layer only maps
//! MCP tools to those functions and bounds outputs.

use crate::retrieval::bound_snippet;
use crate::store::Store;
use crate::vault::Vault;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::{ErrorData as McpError, ServerHandler, schemars, tool, tool_handler, tool_router};
use std::path::PathBuf;

#[derive(Clone)]
pub struct MemorService {
    pub vault_root: PathBuf,
    /// Warm embedding model shared across requests (HTTP service). None =
    /// load per call (stdio) or embeddings unavailable.
    #[cfg(feature = "embed")]
    warm: Option<WarmEmbedder>,
}

/// Shareable warm embedding model for the persistent HTTP service.
///
/// The model lives on a dedicated thread (fastembed's embedder is not
/// `Send`); requests go through a bounded channel and come back over a
/// oneshot. No `Send` bound on the embedder itself is required.
#[cfg(feature = "embed")]
#[derive(Clone)]
struct WarmEmbedder {
    tx: std::sync::mpsc::SyncSender<EmbedJob>,
}

#[cfg(feature = "embed")]
struct EmbedJob {
    query: String,
    reply: tokio::sync::oneshot::Sender<anyhow::Result<Vec<f32>>>,
}

#[cfg(feature = "embed")]
impl WarmEmbedder {
    fn spawn() -> anyhow::Result<Self> {
        let embedder = crate::embed::fastembed_provider::BgeSmallEmbedder::load()?;
        let (tx, rx) = std::sync::mpsc::sync_channel::<EmbedJob>(8);
        std::thread::spawn(move || {
            let mut embedder = embedder;
            for job in rx {
                let _ = job.reply.send(crate::embed::EmbeddingProvider::embed_query(
                    &mut embedder,
                    &job.query,
                ));
            }
        });
        Ok(Self { tx })
    }

    async fn embed_query(&self, query: &str) -> anyhow::Result<Vec<f32>> {
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        let tx = self.tx.clone();
        let q = query.to_string();
        // Never block the executor on a full channel.
        tokio::task::spawn_blocking(move || {
            let _ = tx.send(EmbedJob {
                query: q,
                reply: reply_tx,
            });
        })
        .await
        .map_err(|_| anyhow::anyhow!("embedder task panicked"))?;
        reply_rx
            .await
            .map_err(|_| anyhow::anyhow!("embedder thread gone"))?
    }
}

impl MemorService {
    pub fn new(vault_root: PathBuf) -> Self {
        Self {
            vault_root,
            #[cfg(feature = "embed")]
            warm: None,
        }
    }

    /// Build a service with a pre-loaded embedding model (fails if the model
    /// cannot load; callers may fall back to `new` for FTS-only service).
    #[cfg(feature = "embed")]
    pub fn with_warm_embedder(vault_root: PathBuf) -> anyhow::Result<Self> {
        Ok(Self {
            vault_root,
            warm: Some(WarmEmbedder::spawn()?),
        })
    }

    fn vault(&self) -> Result<Vault, McpError> {
        Vault::open(&self.vault_root)
            .map_err(|e| McpError::internal_error(format!("open vault: {e}"), None))
    }

    fn store(&self) -> Result<Store, McpError> {
        let v = self.vault()?;
        Store::open(&v).map_err(|e| McpError::internal_error(format!("open store: {e}"), None))
    }

    fn ok_text(text: String) -> Result<CallToolResult, McpError> {
        Ok(CallToolResult::success(vec![ContentBlock::text(text)]))
    }

    fn err_text(msg: String) -> Result<CallToolResult, McpError> {
        Ok(CallToolResult::error(vec![ContentBlock::text(msg)]))
    }
}

// ---- param schemas (field docs become JSON Schema descriptions) ----

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct VaultParams {
    /// Vault root directory. Defaults to the server's configured vault.
    pub vault: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct SearchParams {
    /// Query text (exact terms, names, error messages, or natural language).
    pub query: String,
    /// Max hits to return (default 10, max 50).
    pub limit: Option<usize>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ReadNoteParams {
    /// Vault-relative path, e.g. "notes/hello.md".
    pub path: String,
    /// Max characters to return (default 20000).
    pub max_chars: Option<usize>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ReadSectionParams {
    /// Vault-relative path, e.g. "notes/hello.md".
    pub path: String,
    /// Heading text to match (substring).
    pub heading: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ListNotesParams {
    /// Max notes to return (default 100, max 1000).
    pub limit: Option<usize>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct NoteWriteParams {
    /// Vault-relative path, e.g. "notes/new.md".
    pub path: String,
    /// Full Markdown content.
    pub content: Option<String>,
    /// Expected revision ID or SHA-256 (required for update/delete).
    pub expected: Option<String>,
    /// Reason recorded in the revision/tombstone.
    pub reason: Option<String>,
    /// Explicit confirmation for destructive deletes.
    pub confirm: Option<bool>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct MoveParams {
    /// Source vault-relative path.
    pub from: String,
    /// Destination vault-relative path.
    pub to: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct PathParams {
    /// Vault-relative path.
    pub path: String,
}

#[tool_router]
impl MemorService {
    #[tool(description = "Open (or create) a vault at the given path and ensure the index exists.")]
    async fn initialize_vault(
        &self,
        Parameters(p): Parameters<VaultParams>,
    ) -> Result<CallToolResult, McpError> {
        let root = p
            .vault
            .map(PathBuf::from)
            .unwrap_or_else(|| self.vault_root.clone());
        let v = Vault::open(&root)
            .map_err(|e| McpError::internal_error(format!("open vault: {e}"), None))?;
        let mut store = Store::open(&v)
            .map_err(|e| McpError::internal_error(format!("open store: {e}"), None))?;
        let (notes, chunks) = store
            .scan()
            .map_err(|e| McpError::internal_error(format!("scan: {e}"), None))?;
        Self::ok_text(format!(
            "vault ready at {} ({} notes, {} chunks)",
            root.display(),
            notes,
            chunks
        ))
    }

    #[tool(description = "Rescan the vault for changed Markdown files and update the index.")]
    async fn scan_vault(&self) -> Result<CallToolResult, McpError> {
        let mut store = self.store()?;
        let (notes, chunks) = store
            .scan()
            .map_err(|e| McpError::internal_error(format!("scan: {e}"), None))?;
        Self::ok_text(format!(
            "scan complete: {notes} changed notes, {chunks} total chunks"
        ))
    }

    #[tool(
        description = "Index status: note/chunk/revision counts. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn status(&self) -> Result<CallToolResult, McpError> {
        let store = self.store()?;
        let st = store
            .status()
            .map_err(|e| McpError::internal_error(format!("status: {e}"), None))?;
        Self::ok_text(serde_json::to_string_pretty(&st).unwrap_or_default())
    }

    #[tool(
        description = "List notes in the vault. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn list_notes(
        &self,
        Parameters(p): Parameters<ListNotesParams>,
    ) -> Result<CallToolResult, McpError> {
        let store = self.store()?;
        let limit = p.limit.unwrap_or(100).min(1000);
        let notes = store
            .list_notes(limit)
            .map_err(|e| McpError::internal_error(format!("list: {e}"), None))?;
        Self::ok_text(serde_json::to_string_pretty(&notes).unwrap_or_default())
    }

    #[tool(
        description = "Read a full note by vault-relative path. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn read_note(
        &self,
        Parameters(p): Parameters<ReadNoteParams>,
    ) -> Result<CallToolResult, McpError> {
        let v = self.vault()?;
        let abs = match v.resolve(&p.path) {
            Ok(a) => a,
            Err(e) => return Self::err_text(format!("invalid path: {e}")),
        };
        let store = self.store()?;
        match store
            .read_note_by_path(&p.path)
            .map_err(|e| McpError::internal_error(format!("read: {e}"), None))?
        {
            Some((note, text)) => {
                let max = p.max_chars.unwrap_or(20_000).min(100_000);
                let body = bound_snippet(&text, max);
                let _ = abs;
                Self::ok_text(format!(
                    "# {} ({})\nrevision: {}\nhash: sha256:{}\n\n{}",
                    note.path, note.title, note.revision_id, note.content_hash, body
                ))
            }
            None => Self::err_text(format!("note not found: {}", p.path)),
        }
    }

    #[tool(
        description = "Read one section of a note by heading substring. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn read_section(
        &self,
        Parameters(p): Parameters<ReadSectionParams>,
    ) -> Result<CallToolResult, McpError> {
        let v = self.vault()?;
        if v.resolve(&p.path).is_err() {
            return Self::err_text(format!("invalid path: {}", p.path));
        }
        let store = self.store()?;
        match store
            .read_section(&p.path, &p.heading)
            .map_err(|e| McpError::internal_error(format!("read_section: {e}"), None))?
        {
            Some(text) => Self::ok_text(bound_snippet(&text, 20_000)),
            None => Self::err_text(format!("section not found: {} # {}", p.path, p.heading)),
        }
    }

    #[tool(
        description = "Hybrid keyword + semantic search over the vault with exact citations. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn search(
        &self,
        Parameters(p): Parameters<SearchParams>,
    ) -> Result<CallToolResult, McpError> {
        let store = self.store()?;
        let limit = p.limit.unwrap_or(10).min(50);
        let hits = hybrid_search(self, store, &p.query, limit)
            .await
            .map_err(|e| McpError::internal_error(format!("search: {e}"), None))?;
        let bounded: Vec<_> = hits
            .into_iter()
            .map(|mut h| {
                h.snippet = bound_snippet(&h.snippet, 800);
                h
            })
            .collect();
        Self::ok_text(serde_json::to_string_pretty(&bounded).unwrap_or_default())
    }

    #[tool(
        description = "Find notes linking to a path. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn get_backlinks(
        &self,
        Parameters(p): Parameters<PathParams>,
    ) -> Result<CallToolResult, McpError> {
        let v = self.vault()?;
        if v.resolve(&p.path).is_err() {
            return Self::err_text(format!("invalid path: {}", p.path));
        }
        let store = self.store()?;
        let bl = store
            .backlinks(&p.path)
            .map_err(|e| McpError::internal_error(format!("backlinks: {e}"), None))?;
        Self::ok_text(serde_json::to_string_pretty(&bl).unwrap_or_default())
    }

    #[tool(
        description = "Create a note. Fails if the path already exists.",
        annotations(destructive_hint = false)
    )]
    async fn create_note(
        &self,
        Parameters(p): Parameters<NoteWriteParams>,
    ) -> Result<CallToolResult, McpError> {
        let v = self.vault()?;
        if v.resolve(&p.path).is_err() {
            return Self::err_text(format!("invalid path: {}", p.path));
        }
        let Some(content) = p.content else {
            return Self::err_text("content is required".to_string());
        };
        let mut store = self.store()?;
        match store.create_note(&p.path, &content) {
            Ok(note) => Self::ok_text(serde_json::to_string_pretty(&note).unwrap_or_default()),
            Err(e) => Self::err_text(format!("create failed: {e}")),
        }
    }

    #[tool(
        description = "Update a note. Requires expected revision ID or SHA-256; fails on conflict instead of overwriting.",
        annotations(destructive_hint = false)
    )]
    async fn update_note(
        &self,
        Parameters(p): Parameters<NoteWriteParams>,
    ) -> Result<CallToolResult, McpError> {
        let v = self.vault()?;
        if v.resolve(&p.path).is_err() {
            return Self::err_text(format!("invalid path: {}", p.path));
        }
        let (Some(content), Some(expected)) = (p.content, p.expected) else {
            return Self::err_text("content and expected revision/hash are required".to_string());
        };
        let mut store = self.store()?;
        match store.update_note(&p.path, &content, &expected, p.reason.as_deref()) {
            Ok(note) => Self::ok_text(serde_json::to_string_pretty(&note).unwrap_or_default()),
            Err(e) => Self::err_text(format!("update failed: {e}")),
        }
    }

    #[tool(
        description = "Move/rename a note, preserving its stable identity.",
        annotations(destructive_hint = false)
    )]
    async fn move_note(
        &self,
        Parameters(p): Parameters<MoveParams>,
    ) -> Result<CallToolResult, McpError> {
        let v = self.vault()?;
        if v.resolve(&p.from).is_err() {
            return Self::err_text(format!("invalid path: {}", p.from));
        }
        if v.resolve(&p.to).is_err() {
            return Self::err_text(format!("invalid path: {}", p.to));
        }
        let mut store = self.store()?;
        match store.move_note(&p.from, &p.to) {
            Ok(note) => Self::ok_text(serde_json::to_string_pretty(&note).unwrap_or_default()),
            Err(e) => Self::err_text(format!("move failed: {e}")),
        }
    }

    #[tool(
        description = "Delete a note to a recoverable tombstone. Requires expected revision/hash and confirm=true.",
        annotations(destructive_hint = true)
    )]
    async fn delete_note(
        &self,
        Parameters(p): Parameters<NoteWriteParams>,
    ) -> Result<CallToolResult, McpError> {
        let v = self.vault()?;
        if v.resolve(&p.path).is_err() {
            return Self::err_text(format!("invalid path: {}", p.path));
        }
        let Some(expected) = p.expected else {
            return Self::err_text("expected revision/hash is required".to_string());
        };
        if !p.confirm.unwrap_or(false) {
            return Self::err_text("delete requires confirm=true".to_string());
        }
        let mut store = self.store()?;
        match store.delete_note(&p.path, &expected, true, p.reason.as_deref()) {
            Ok(t) => Self::ok_text(serde_json::to_string_pretty(&t).unwrap_or_default()),
            Err(e) => Self::err_text(format!("delete failed: {e}")),
        }
    }

    #[tool(
        description = "Restore a deleted note from its tombstone.",
        annotations(destructive_hint = false)
    )]
    async fn restore_note(
        &self,
        Parameters(p): Parameters<PathParams>,
    ) -> Result<CallToolResult, McpError> {
        let v = self.vault()?;
        if v.resolve(&p.path).is_err() {
            return Self::err_text(format!("invalid path: {}", p.path));
        }
        let mut store = self.store()?;
        match store.restore_note(&p.path) {
            Ok(note) => Self::ok_text(serde_json::to_string_pretty(&note).unwrap_or_default()),
            Err(e) => Self::err_text(format!("restore failed: {e}")),
        }
    }
}

#[tool_handler(name = "memor", version = "0.1.0")]
impl ServerHandler for MemorService {}

/// Hybrid search shared by the MCP tools: warm embedder when present,
/// per-call model load otherwise (embed build), else FTS5-only.
/// Model load failure degrades to FTS5 with a warning.
#[cfg_attr(not(feature = "embed"), allow(unused_variables))]
async fn hybrid_search(
    svc: &MemorService,
    store: Store,
    query: &str,
    limit: usize,
) -> anyhow::Result<Vec<crate::retrieval::Hit>> {
    #[cfg(feature = "embed")]
    {
        if store.vec_count().unwrap_or(0) > 0 {
            if let Some(warm) = svc.warm.as_ref() {
                // Persistent-service fast path: reuse the warm model.
                match warm.embed_query(query).await {
                    Ok(qv) => {
                        return crate::retrieval::hybrid_search_with_vector(
                            &store,
                            query,
                            Some(&qv),
                            limit,
                        );
                    }
                    Err(err) => {
                        tracing::warn!("warm embedder failed, falling back: {err:#}");
                    }
                }
            }
            match crate::embed::fastembed_provider::BgeSmallEmbedder::load() {
                Ok(mut e) => {
                    return crate::retrieval::hybrid_search(&store, query, Some(&mut e), limit);
                }
                Err(err) => tracing::warn!("embedder unavailable, FTS-only: {err:#}"),
            }
        }
    }
    crate::retrieval::hybrid_search(&store, query, None, limit)
}
