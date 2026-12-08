//! Domain data model: stable note identity, revisions, tombstones, chunks.
//!
//! Markdown files are canonical. Everything here describes them; derived
//! indexes (FTS5, vectors) reference these IDs and hashes.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A note has a stable UUID identity. The path is a mutable locator.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Note {
    pub id: Uuid,
    pub path: String,
    pub title: String,
    pub content_hash: String,
    pub revision_id: Uuid,
    pub updated_at: DateTime<Utc>,
    pub deleted: bool,
    /// From YAML front matter (`tags:`); empty when absent.
    #[serde(default)]
    pub tags: Vec<String>,
    /// From YAML front matter (`aliases:`); empty when absent.
    #[serde(default)]
    pub aliases: Vec<String>,
    /// File-canonical supersede link (`superseded_by:` front matter).
    /// `None` = current. Present = stale, superseded by target path.
    #[serde(default)]
    pub superseded_by: Option<String>,
    /// Computed: `superseded_by.is_some()`. Duplicated for cheap filtering
    /// without Option plumbing in every consumer.
    #[serde(default)]
    pub is_stale: bool,
}

/// Every mutation creates a revision. Updates require an expected
/// revision ID or SHA-256 hash (compare-and-swap).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Revision {
    pub id: Uuid,
    pub note_id: Uuid,
    pub content_hash: String,
    pub created_at: DateTime<Utc>,
    pub origin: RevisionOrigin,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RevisionOrigin {
    Created,
    Updated,
    Moved,
    Deleted,
    External,
    Restored,
}

/// Durable record of a delete so notes can be restored.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tombstone {
    pub note_id: Uuid,
    pub previous_revision: Uuid,
    pub previous_hash: String,
    pub previous_path: String,
    pub deleted_at: DateTime<Utc>,
    pub reason: Option<String>,
}

/// A heading-aware chunk with full provenance for citations.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Chunk {
    pub id: Uuid,
    pub note_id: Uuid,
    pub revision_id: Uuid,
    pub heading_path: Vec<String>,
    pub start_line: u32,
    pub end_line: u32,
    pub start_byte: usize,
    pub end_byte: usize,
    pub text: String,
    pub token_count: usize,
    pub embedding_model: Option<String>,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_encode(&hasher.finalize())
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0xf) as usize] as char);
    }
    s
}
