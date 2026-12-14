//! memor — local-first Markdown second brain for AI agents.
//!
//! Markdown files are the canonical source of truth. The search index
//! (chunks, FTS5, embeddings, vectors) is derived and rebuildable without
//! touching note IDs, revisions, tombstones, or audit history.
//!
//! Milestone 1 (this scaffold): vault scan, heading-aware chunking,
//! SQLite + FTS5 catalog, CLI search/read/status, MCP stdio search/read/status.
//! Embeddings (`fastembed` + `sqlite-vec`) live behind the `embed` feature.

pub mod embed;
pub mod exclude;
pub mod graph;
pub mod vaults;
pub mod markdown;
pub mod mcp;
pub mod model;
pub mod retrieval;
pub mod service;
pub mod store;
pub mod vault;
pub mod watch;

pub use model::{Chunk, Note, Revision};
pub use store::{NotesSort, Store};
pub use vault::{Vault, VaultError};
