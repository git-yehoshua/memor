//! SQLite catalog + FTS5 keyword index.
//!
//! The database is derived data: Markdown files are canonical and the full
//! index can be rebuilt with `brain rebuild`. Uses `rusqlite` bundled
//! SQLite so Windows needs no system SQLite.

use crate::markdown::chunk_note;
use crate::model::{Chunk, Note, RevisionOrigin, sha256_hex};
use crate::vault::Vault;
use anyhow::{Context, Result};
use chrono::Utc;
use rusqlite::{Connection, params};
use std::path::Path;
use uuid::Uuid;

pub struct Store {
    conn: Connection,
    vault_root: std::path::PathBuf,
}

impl Store {
    pub fn open(vault: &Vault) -> Result<Self> {
        let db_path = vault.db_path();
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(&db_path)
            .with_context(|| format!("open db at {}", db_path.display()))?;
        let store = Self {
            conn,
            vault_root: vault.root().to_path_buf(),
        };
        store.migrate()?;
        Ok(store)
    }

    pub fn open_at(db_path: &Path, vault_root: &Path) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(db_path)?;
        let store = Self {
            conn,
            vault_root: vault_root.to_path_buf(),
        };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&self) -> Result<()> {
        self.conn.execute_batch(
            r#"
            PRAGMA journal_mode=WAL;
            CREATE TABLE IF NOT EXISTS notes (
                id TEXT PRIMARY KEY,
                path TEXT NOT NULL UNIQUE,
                title TEXT NOT NULL DEFAULT '',
                content_hash TEXT NOT NULL DEFAULT '',
                revision_id TEXT NOT NULL DEFAULT '',
                updated_at TEXT NOT NULL DEFAULT '',
                deleted INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS revisions (
                id TEXT PRIMARY KEY,
                note_id TEXT NOT NULL,
                content_hash TEXT NOT NULL,
                created_at TEXT NOT NULL,
                origin TEXT NOT NULL,
                message TEXT
            );
            CREATE TABLE IF NOT EXISTS tombstones (
                note_id TEXT PRIMARY KEY,
                previous_revision TEXT NOT NULL,
                previous_hash TEXT NOT NULL,
                previous_path TEXT NOT NULL,
                deleted_at TEXT NOT NULL,
                reason TEXT
            );
            CREATE TABLE IF NOT EXISTS chunks (
                id TEXT PRIMARY KEY,
                note_id TEXT NOT NULL,
                revision_id TEXT NOT NULL,
                heading_path TEXT NOT NULL DEFAULT '[]',
                start_line INTEGER NOT NULL DEFAULT 1,
                end_line INTEGER NOT NULL DEFAULT 1,
                start_byte INTEGER NOT NULL DEFAULT 0,
                end_byte INTEGER NOT NULL DEFAULT 0,
                text TEXT NOT NULL,
                token_count INTEGER NOT NULL DEFAULT 0
            );
            CREATE VIRTUAL TABLE IF NOT EXISTS chunks_fts USING fts5(
                chunk_id UNINDEXED, note_id UNINDEXED, title, heading_path, text,
                tokenize='porter'
            );
            "#,
        )?;
        Ok(())
    }

    /// Full rescan: walk *.md files, upsert notes, re-chunk changed files.
    /// Returns (notes, chunks).
    pub fn scan(&mut self) -> Result<(usize, usize)> {
        let files = collect_markdown_files(&self.vault_root);
        let mut note_count = 0;
        for abs in files {
            let rel = abs
                .strip_prefix(&self.vault_root)
                .unwrap_or(&abs)
                .to_string_lossy()
                .replace('\\', "/");
            // Skip internal db dir.
            if rel.starts_with(".memor/") {
                continue;
            }
            let bytes = std::fs::read(&abs)?;
            let hash = sha256_hex(&bytes);
            let text = String::from_utf8_lossy(&bytes).to_string();

            let existing: Option<(String, String)> = self
                .conn
                .query_row(
                    "SELECT id, content_hash FROM notes WHERE path = ?1",
                    params![rel],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .ok();

            if let Some((id, old_hash)) = existing {
                if old_hash == hash {
                    continue;
                }
                let note_id = Uuid::parse_str(&id).unwrap_or_else(|_| Uuid::new_v4());
                self.apply_new_revision(&note_id, &rel, &text, &hash, RevisionOrigin::External, None)?;
            } else {
                let note_id = Uuid::new_v4();
                self.insert_note(&note_id, &rel, &text, &hash, RevisionOrigin::Created)?;
            }
            note_count += 1;
        }
        let chunk_count = self.count_chunks()?;
        Ok((note_count, chunk_count))
    }

    fn insert_note(
        &mut self,
        note_id: &Uuid,
        rel: &str,
        text: &str,
        hash: &str,
        origin: RevisionOrigin,
    ) -> Result<()> {
        let parsed = crate::markdown::parse_note(text);
        let rev_id = Uuid::new_v4();
        let now = Utc::now().to_rfc3339();
        let origin_s = serde_json::to_string(&origin)?.trim_matches('"').to_string();
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO notes (id, path, title, content_hash, revision_id, updated_at, deleted) VALUES (?1,?2,?3,?4,?5,?6,0)
             ON CONFLICT(path) DO UPDATE SET title=excluded.title, content_hash=excluded.content_hash, revision_id=excluded.revision_id, updated_at=excluded.updated_at, deleted=0",
            params![note_id.to_string(), rel, parsed.title, hash, rev_id.to_string(), now],
        )?;
        tx.execute(
            "INSERT INTO revisions (id, note_id, content_hash, created_at, origin, message) VALUES (?1,?2,?3,?4,?5,NULL)",
            params![rev_id.to_string(), note_id.to_string(), hash, now, origin_s],
        )?;
        tx.commit()?;
        self.rewrite_chunks(note_id, &rev_id, rel, &parsed.title, text)?;
        Ok(())
    }

    fn apply_new_revision(
        &mut self,
        note_id: &Uuid,
        rel: &str,
        text: &str,
        hash: &str,
        origin: RevisionOrigin,
        message: Option<&str>,
    ) -> Result<()> {
        let parsed = crate::markdown::parse_note(text);
        let rev_id = Uuid::new_v4();
        let now = Utc::now().to_rfc3339();
        let origin_s = serde_json::to_string(&origin)?.trim_matches('"').to_string();
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE notes SET title=?1, content_hash=?2, revision_id=?3, updated_at=?4, deleted=0 WHERE id=?5",
            params![parsed.title, hash, rev_id.to_string(), now, note_id.to_string()],
        )?;
        tx.execute(
            "INSERT INTO revisions (id, note_id, content_hash, created_at, origin, message) VALUES (?1,?2,?3,?4,?5,?6)",
            params![rev_id.to_string(), note_id.to_string(), hash, now, origin_s, message],
        )?;
        tx.commit()?;
        self.rewrite_chunks(note_id, &rev_id, rel, &parsed.title, text)?;
        Ok(())
    }

    fn rewrite_chunks(
        &mut self,
        note_id: &Uuid,
        rev_id: &Uuid,
        rel: &str,
        title: &str,
        text: &str,
    ) -> Result<()> {
        let chunks: Vec<Chunk> = chunk_note(*note_id, *rev_id, text, 1200);
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM chunks WHERE note_id = ?1", params![note_id.to_string()])?;
        tx.execute(
            "DELETE FROM chunks_fts WHERE note_id = ?1",
            params![note_id.to_string()],
        )?;
        for c in &chunks {
            let heading = serde_json::to_string(&c.heading_path)?;
            tx.execute(
                "INSERT INTO chunks (id, note_id, revision_id, heading_path, start_line, end_line, start_byte, end_byte, text, token_count) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![c.id.to_string(), note_id.to_string(), rev_id.to_string(), heading, c.start_line, c.end_line, c.start_byte as i64, c.end_byte as i64, c.text, c.token_count as i64],
            )?;
            tx.execute(
                "INSERT INTO chunks_fts (chunk_id, note_id, title, heading_path, text) VALUES (?1,?2,?3,?4,?5)",
                params![c.id.to_string(), note_id.to_string(), title, heading, c.text],
            )?;
        }
        tx.commit()?;
        let _ = rel;
        Ok(())
    }

    pub fn rebuild(&mut self) -> Result<(usize, usize)> {
        self.conn.execute_batch(
            "DELETE FROM chunks_fts; DELETE FROM chunks; DELETE FROM revisions; DELETE FROM notes; DELETE FROM tombstones;",
        )?;
        self.scan()
    }

    pub fn list_notes(&self, limit: usize) -> Result<Vec<Note>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, path, title, content_hash, revision_id, updated_at, deleted FROM notes WHERE deleted = 0 ORDER BY path LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |r| {
            let id: String = r.get(0)?;
            let rev: String = r.get(4)?;
            Ok(Note {
                id: Uuid::parse_str(&id).unwrap_or_else(|_| Uuid::nil()),
                path: r.get(1)?,
                title: r.get(2)?,
                content_hash: r.get(3)?,
                revision_id: Uuid::parse_str(&rev).unwrap_or_else(|_| Uuid::nil()),
                updated_at: r
                    .get::<_, String>(5)?
                    .parse()
                    .unwrap_or_else(|_| Utc::now()),
                deleted: r.get::<_, i64>(6)? != 0,
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>().context("list notes")
    }

    pub fn read_note_by_path(&self, rel: &str) -> Result<Option<(Note, String)>> {
        let row: Option<(String, String, String, String, String)> = self
            .conn
            .query_row(
                "SELECT id, title, content_hash, revision_id, updated_at FROM notes WHERE path = ?1 AND deleted = 0",
                params![rel],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .ok();
        let Some((id, title, hash, rev, updated)) = row else {
            return Ok(None);
        };
        let abs = self.vault_root.join(rel);
        let text = std::fs::read_to_string(&abs).unwrap_or_default();
        Ok(Some((
            Note {
                id: Uuid::parse_str(&id).unwrap_or_else(|_| Uuid::nil()),
                path: rel.to_string(),
                title,
                content_hash: hash,
                revision_id: Uuid::parse_str(&rev).unwrap_or_else(|_| Uuid::nil()),
                updated_at: updated.parse().unwrap_or_else(|_| Utc::now()),
                deleted: false,
            },
            text,
        )))
    }

    pub fn fts_search(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<crate::retrieval::Hit>> {
        let mut stmt = self.conn.prepare(
            "SELECT chunk_id, note_id, title, heading_path, snippet(chunks_fts, 4, '<mark>', '</mark>', '…', 24) AS snippet, bm25(chunks_fts) AS rank
             FROM chunks_fts WHERE chunks_fts MATCH ?1 ORDER BY rank LIMIT ?2",
        )?;
        let safe = sanitize_fts_query(query);
        let rows = stmt.query_map(params![safe, limit as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, f64>(5)?,
            ))
        })?;
        let mut hits = Vec::new();
        for row in rows {
            let (chunk_id, note_id, title, heading_json, snippet, rank) = row?;
            // Resolve note path + lines for citations.
            let (path, start_line, end_line): (String, u32, u32) = self
                .conn
                .query_row(
                    "SELECT n.path, c.start_line, c.end_line FROM chunks c JOIN notes n ON n.id = c.note_id WHERE c.id = ?1",
                    params![chunk_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap_or((String::new(), 1, 1));
            hits.push(crate::retrieval::Hit {
                note_id,
                path,
                title,
                heading_path: serde_json::from_str(&heading_json).unwrap_or_default(),
                start_line,
                end_line,
                chunk_id,
                method: "fts".to_string(),
                score: -rank,
                snippet,
                content_hash: String::new(),
                revision_id: String::new(),
            });
        }
        Ok(hits)
    }

    pub fn status(&self) -> Result<Status> {
        let notes: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM notes WHERE deleted = 0", [], |r| r.get(0))?;
        let chunks: i64 = self.conn.query_row("SELECT COUNT(*) FROM chunks", [], |r| r.get(0))?;
        let revisions: i64 =
            self.conn.query_row("SELECT COUNT(*) FROM revisions", [], |r| r.get(0))?;
        Ok(Status {
            notes: notes as usize,
            chunks: chunks as usize,
            revisions: revisions as usize,
            db_size_bytes: 0,
        })
    }

    fn count_chunks(&self) -> Result<usize> {
        let n: i64 = self.conn.query_row("SELECT COUNT(*) FROM chunks", [], |r| r.get(0))?;
        Ok(n as usize)
    }

    /// Fetch chunk texts for a section (used by read_section).
    pub fn read_section(&self, rel: &str, heading: &str) -> Result<Option<String>> {
        let note_id: Option<String> = self
            .conn
            .query_row("SELECT id FROM notes WHERE path = ?1 AND deleted = 0", params![rel], |r| {
                r.get(0)
            })
            .ok();
        let Some(note_id) = note_id else {
            return Ok(None);
        };
        let mut stmt = self.conn.prepare(
            "SELECT text FROM chunks WHERE note_id = ?1 AND heading_path LIKE ?2 ORDER BY start_line LIMIT 20",
        )?;
        let like = format!("%{heading}%");
        let rows = stmt.query_map(params![note_id, like], |r| r.get::<_, String>(0))?;
        let mut out = String::new();
        for r in rows {
            out.push_str(&r?);
            out.push_str("\n\n");
        }
        if out.is_empty() {
            return Ok(None);
        }
        Ok(Some(out))
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Status {
    pub notes: usize,
    pub chunks: usize,
    pub revisions: usize,
    pub db_size_bytes: u64,
}

fn collect_markdown_files(root: &Path) -> Vec<std::path::PathBuf> {
    walkdir::WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
        .map(|e| e.into_path())
        .filter(|p| {
            p.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("md")).unwrap_or(false)
        })
        .collect()
}

fn sanitize_fts_query(q: &str) -> String {
    // Quote each term so special FTS5 chars in error messages / code don't break MATCH.
    let terms: Vec<String> = q
        .split_whitespace()
        .take(20)
        .map(|t| format!("\"{}\"", t.replace('"', "")))
        .collect();
    if terms.is_empty() {
        "\"\"".to_string()
    } else {
        terms.join(" OR ")
    }
}

#[allow(dead_code)]
fn _revision_origin_label(o: &RevisionOrigin) -> &'static str {
    match o {
        RevisionOrigin::Created => "created",
        RevisionOrigin::Updated => "updated",
        RevisionOrigin::Moved => "moved",
        RevisionOrigin::External => "external",
        RevisionOrigin::Restored => "restored",
    }
}
