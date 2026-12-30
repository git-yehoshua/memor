//! SQLite catalog + FTS5 keyword index.
//!
//! The search index is derived data: Markdown files are canonical and it can
//! be rebuilt with `memor rebuild`, which preserves note IDs, revisions,
//! tombstones, and audit history. Uses `rusqlite` bundled SQLite so Windows
//! needs no system SQLite.

use crate::exclude::{ExcludeSet, SkippedCounts, walk_vault};
use crate::markdown::{chunk_note, extract_links_with};
use crate::model::{Chunk, Note, RevisionOrigin, Tombstone, sha256_hex};
use crate::vault::Vault;
use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::Path;
use std::time::Duration;
use uuid::Uuid;

pub struct Store {
    conn: Connection,
    vault_root: std::path::PathBuf,
    /// Capability handle: every note byte goes through this directory handle.
    dir: cap_std::fs::Dir,
}

/// How long a connection waits on a locked database before failing.
///
/// rusqlite already applies a 5 s default on every open (which is why a
/// 5 s-overlapping writer used to fail after ~5 s); 30 s covers a full
/// watcher reconcile of a large vault while still failing closed with an
/// actionable message instead of hanging forever.
pub const BUSY_TIMEOUT: Duration = Duration::from_secs(30);

/// Current catalog schema version, recorded in `meta` for future migrations.
/// v2 adds `notes.superseded_by` (janitor: file-canonical supersede link).
/// v3 adds `edges` + `edge_evidence` (derived, provenance-carrying graph layer).
/// v4 adds `communities` + `community_members` (stable Leiden partitions).
pub const SCHEMA_VERSION: &str = "4";

/// Current chunker version, recorded in `meta` as `chunker_version`.
/// Bump when `markdown::chunk_note` changes paragraph splitting: `doctor`
/// warns on DBs built by an older chunker, and `rebuild` re-chunks drifted
/// notes in place (note UUIDs and revisions are preserved).
/// `"1"` is the CRLF-fixed chunker; a DB with chunks but no marker is legacy.
pub const CHUNKER_VERSION: &str = "1";

/// Sort order for `list_notes_sorted` (retro #1: recency needs
/// `updated_at DESC`, path order cannot answer "last memorized").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotesSort {
    Path,
    Updated,
}

impl NotesSort {
    /// Parse CLI/MCP `sort` param (`path` default, `updated` for recency).
    pub fn parse(s: Option<&str>) -> Result<Self> {
        match s.unwrap_or("path").to_ascii_lowercase().as_str() {
            "path" => Ok(Self::Path),
            "updated" | "updated_at" | "recent" | "recency" => Ok(Self::Updated),
            other => bail!("invalid sort '{other}': expected 'path' or 'updated'"),
        }
    }
}

/// Normalize a `since` cursor to UTC RFC3339 for comparison against stored
/// `to_rfc3339()` timestamps. Accepts RFC3339 or `YYYY-MM-DD` (midnight UTC).
/// Delta cursor helper (token audit 2026-12-30): see `audit_log_filtered` and
/// `list_notes_sorted_since`.
pub fn normalize_since(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("since must not be empty");
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        return Ok(dt.with_timezone(&chrono::Utc).to_rfc3339());
    }
    if let Ok(date) = chrono::NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        if let Some(naive) = date.and_hms_opt(0, 0, 0) {
            let dt = chrono::DateTime::<chrono::Utc>::from_naive_utc_and_offset(naive, chrono::Utc);
            return Ok(dt.to_rfc3339());
        }
    }
    bail!("invalid since '{raw}': use RFC3339 (e.g. 2026-12-30T15:00:00Z) or YYYY-MM-DD")
}

/// `meta` key holding [`CHUNKER_VERSION`] for the chunks in this DB.
pub const CHUNKER_VERSION_KEY: &str = "chunker_version";

/// Unique title/alias → note path index for resolving `[[Note Title]]` wiki
/// links. Ambiguous terms are dropped rather than guessed.
struct TitleAliasIndex {
    term_to_path: HashMap<String, String>,
    paths: HashSet<String>,
}

impl TitleAliasIndex {
    fn normalize(raw: &str) -> String {
        raw.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_lowercase()
    }

    fn resolve(&self, raw: &str) -> Option<String> {
        let raw = raw.split('#').next().unwrap_or("").trim();
        if raw.is_empty() {
            return None;
        }
        if self.paths.contains(raw) {
            return Some(raw.to_string());
        }
        let with_md = format!("{raw}.md");
        if self.paths.contains(&with_md) {
            return Some(with_md);
        }
        self.term_to_path.get(&Self::normalize(raw)).cloned()
    }

    fn add_term(map: &mut HashMap<String, Option<String>>, raw: &str, path: &str) {
        let term = Self::normalize(raw);
        if term.is_empty() {
            return;
        }
        match map.get_mut(&term) {
            None => {
                map.insert(term, Some(path.to_string()));
            }
            Some(slot) => {
                if slot.as_deref() != Some(path) {
                    *slot = None; // ambiguous: never guess
                }
            }
        }
    }
}

impl Store {
    pub fn open(vault: &Vault) -> Result<Self> {
        Self::open_with_busy_timeout(vault, BUSY_TIMEOUT)
    }

    fn open_with_busy_timeout(vault: &Vault, timeout: Duration) -> Result<Self> {
        register_vec_extension();
        let db_path = vault.db_path();
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(&db_path)
            .with_context(|| format!("open db at {}", db_path.display()))?;
        conn.busy_timeout(timeout)?;
        let dir = vault
            .dir_handle()
            .map_err(|e| anyhow!("open vault dir handle: {e}"))?;
        let store = Self {
            conn,
            vault_root: vault.root().to_path_buf(),
            dir,
        };
        store
            .migrate()
            .map_err(|e| map_busy_error(&store.vault_root, e))?;
        Ok(store)
    }

    /// Open a vault that must already be initialized. Refuses a directory
    /// without `.memor/memor.db` (naming it and pointing at `memor init`)
    /// instead of running against a silent empty fork. `init` remains the
    /// only bootstrapper (via [`Vault::open`] + [`Store::open`]).
    pub fn open_existing(vault: &Vault) -> Result<Self> {
        vault.require_initialized()?;
        Self::open(vault)
    }

    /// Open a write transaction, mapping lock contention to an actionable
    /// error naming the vault instead of a bare SQLite code.
    ///
    /// Uses `IMMEDIATE` (RESERVED taken at BEGIN) rather than deferred so
    /// contention surfaces here — inside the mapped helper — instead of at
    /// some later statement deep in the call chain.
    fn write_tx(&mut self) -> Result<rusqlite::Transaction<'_>> {
        let root = self.vault_root.clone();
        self.conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| map_busy_error(&root, e.into()))
    }

    pub fn open_at(db_path: &Path, vault_root: &Path) -> Result<Self> {
        register_vec_extension();
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::create_dir_all(vault_root)?;
        let conn = Connection::open(db_path)?;
        let dir = cap_std::fs::Dir::open_ambient_dir(vault_root, cap_std::ambient_authority())?;
        let store = Self {
            conn,
            vault_root: vault_root.to_path_buf(),
            dir,
        };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&self) -> Result<()> {
        // Fast path: a current schema needs no DDL, and DDL takes the write
        // lock — skipping it keeps read-only commands (status, search, ...)
        // working while another process holds a write lock. A missing or
        // outdated meta table falls through to the full idempotent batch.
        if self.schema_current()? {
            return Ok(());
        }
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
                deleted INTEGER NOT NULL DEFAULT 0,
                superseded_by TEXT DEFAULT NULL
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
            CREATE TABLE IF NOT EXISTS links (
                src_note TEXT NOT NULL,
                dest_path TEXT NOT NULL,
                PRIMARY KEY (src_note, dest_path)
            );
            CREATE TABLE IF NOT EXISTS audit (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                created_at TEXT NOT NULL,
                op TEXT NOT NULL,
                note_id TEXT NOT NULL DEFAULT '',
                detail TEXT NOT NULL DEFAULT ''
            );
            CREATE TABLE IF NOT EXISTS meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS tags (
                note_id TEXT NOT NULL,
                tag TEXT NOT NULL,
                PRIMARY KEY (note_id, tag)
            );
            CREATE TABLE IF NOT EXISTS aliases (
                note_id TEXT NOT NULL,
                alias TEXT NOT NULL,
                PRIMARY KEY (note_id, alias)
            );
            CREATE TABLE IF NOT EXISTS edges (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                src_note TEXT NOT NULL,
                dst_note TEXT NOT NULL,
                src_path TEXT NOT NULL,
                dst_path TEXT NOT NULL,
                layer TEXT NOT NULL,
                kind TEXT NOT NULL,
                weight REAL NOT NULL DEFAULT 1,
                confidence REAL NOT NULL DEFAULT 1,
                method TEXT NOT NULL,
                src_rev TEXT,
                dst_rev TEXT,
                status TEXT NOT NULL DEFAULT 'derived'
            );
            CREATE UNIQUE INDEX IF NOT EXISTS edges_key ON edges(src_note, dst_note, layer, kind);
            CREATE INDEX IF NOT EXISTS edges_src ON edges(src_note);
            CREATE INDEX IF NOT EXISTS edges_dst ON edges(dst_note);
            CREATE TABLE IF NOT EXISTS edge_evidence (
                edge_id INTEGER NOT NULL,
                chunk_id TEXT,
                start_line INTEGER,
                end_line INTEGER
            );
            CREATE INDEX IF NOT EXISTS edge_evidence_edge ON edge_evidence(edge_id);
            CREATE TABLE IF NOT EXISTS communities (
                id TEXT PRIMARY KEY,
                partition TEXT NOT NULL,
                resolution REAL NOT NULL,
                label TEXT NOT NULL DEFAULT '',
                size INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS community_members (
                community_id TEXT NOT NULL,
                note_id TEXT NOT NULL,
                PRIMARY KEY (community_id, note_id)
            );
            CREATE INDEX IF NOT EXISTS community_members_note ON community_members(note_id);
            "#,
        )?;
        // v2 migration: existing v1 DBs lack `notes.superseded_by`.
        // `ADD COLUMN` is a no-op when the column already exists (fresh v2).
        if !self.has_notes_superseded_by()? {
            self.conn.execute(
                "ALTER TABLE notes ADD COLUMN superseded_by TEXT DEFAULT NULL",
                [],
            )?;
        }
        // Backfill from front matter so old notes gain links without a scan.
        // Best-effort: unreadable files stay NULL and heal on next scan.
        self.backfill_superseded_by()?;
        // Schema version upsert (not INSERT OR IGNORE: upgrades must move 1→2).
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES ('schema_version', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![SCHEMA_VERSION],
        )?;
        // Fresh DBs (no chunks yet) are current-chunker by construction, so
        // mark them and keep `doctor` quiet. DBs that already hold chunks
        // keep no marker and warn as legacy until a rebuild re-chunks them.
        self.conn.execute(
            "INSERT INTO meta (key, value) SELECT 'chunker_version', ?1 WHERE NOT EXISTS (SELECT 1 FROM chunks) AND NOT EXISTS (SELECT 1 FROM meta WHERE key = 'chunker_version')",
            params![CHUNKER_VERSION],
        )?;
        Ok(())
    }

    fn has_notes_superseded_by(&self) -> Result<bool> {
        let cols: Vec<String> = self
            .conn
            .prepare("PRAGMA table_info(notes)")?
            .query_map([], |r| r.get::<_, String>(1))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(cols.iter().any(|c| c == "superseded_by"))
    }

    /// Resolve raw `superseded_by` front-matter to vault-relative posix.
    fn resolve_superseded(note_dir: &str, text: &str) -> Option<String> {
        let raw = crate::markdown::parse_front_matter(text).superseded_by?;
        crate::markdown::normalize_superseded_target(note_dir, &raw)
    }

    fn backfill_superseded_by(&self) -> Result<()> {
        let rows: Vec<(String, String)> = self
            .conn
            .prepare("SELECT id, path FROM notes WHERE deleted = 0 AND superseded_by IS NULL")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for (id, path) in rows {
            let bytes = match self.dir.read(&path) {
                Ok(b) => b,
                Err(_) => continue,
            };
            let text = String::from_utf8_lossy(&bytes).to_string();
            let note_dir = path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
            let resolved = Self::resolve_superseded(note_dir, &text);
            // Skip self-links: treated as absent (doctor also warns).
            let resolved = resolved.filter(|t| t != &path);
            self.conn.execute(
                "UPDATE notes SET superseded_by = ?1 WHERE id = ?2",
                params![resolved, id],
            )?;
        }
        Ok(())
    }

    /// True when the stored schema version matches this build. Any failure
    /// (missing `meta` table on a fresh DB, unreadable value) means "not
    /// current", which safely falls through to the full DDL batch.
    fn schema_current(&self) -> Result<bool> {
        let stored: std::result::Result<String, rusqlite::Error> = self.conn.query_row(
            "SELECT value FROM meta WHERE key='schema_version'",
            [],
            |r| r.get(0),
        );
        match stored {
            Ok(v) => Ok(v == SCHEMA_VERSION),
            Err(_) => Ok(false),
        }
    }

    /// Full rescan: walk *.md files, upsert notes, re-chunk changed files.
    /// Applies built-in default excludes + `.memorignore` (+ CLI `extra`).
    /// Returns (changed_notes, total_chunks). See `scan_with_excludes` for the
    /// extended report (skip counts, purge count).
    pub fn scan(&mut self) -> Result<(usize, usize)> {
        let report = self.scan_with_excludes(&[], false)?;
        Ok((report.changed, report.total_chunks))
    }

    /// Full rescan with explicit extra exclude patterns and skip accounting.
    ///
    /// Fail-closed ordering: the directory walk completes (or aborts with
    /// `Err`) BEFORE any index mutation or purge, so an incomplete walk can
    /// never delete indexed notes.
    pub fn scan_with_excludes(&mut self, extra: &[String], verbose: bool) -> Result<ScanReport> {
        let excludes = ExcludeSet::load(&self.vault_root, extra);
        let walk = walk_vault(&self.vault_root, &excludes, verbose)?;
        let mut note_count = 0;
        for abs in &walk.files {
            let rel = abs
                .strip_prefix(&self.vault_root)
                .unwrap_or(abs)
                .to_string_lossy()
                .replace('\\', "/");
            // Regular files only, through the capability handle: symlinks,
            // junctions, and unreadable files are skipped, never followed.
            // (A locked file warns here and surfaces as untracked in doctor.)
            let bytes = match self.read_note_bytes(&rel) {
                Ok(b) => b,
                Err(e) => {
                    tracing::warn!("scan skipping {rel}: {e:#}");
                    continue;
                }
            };
            let hash = sha256_hex(&bytes);
            let text = String::from_utf8_lossy(&bytes).to_string();

            let existing: Option<(String, String, i64)> = self
                .conn
                .query_row(
                    "SELECT id, content_hash, deleted FROM notes WHERE path = ?1",
                    params![rel],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .ok();

            if let Some((id, old_hash, deleted)) = existing {
                if old_hash == hash && deleted == 0 {
                    continue;
                }
                let note_id = Uuid::parse_str(&id).unwrap_or_else(|_| Uuid::new_v4());
                if deleted != 0 {
                    // File reappeared on a tombstoned path: un-delete as external restore.
                    self.apply_new_revision(
                        &note_id,
                        &rel,
                        &text,
                        &hash,
                        RevisionOrigin::External,
                        Some("file recreated externally after delete"),
                    )?;
                    self.conn.execute(
                        "DELETE FROM tombstones WHERE note_id = ?1",
                        params![note_id.to_string()],
                    )?;
                    self.audit(
                        "external_restore",
                        &note_id.to_string(),
                        &format!("{rel} recreated on disk"),
                    )?;
                } else {
                    self.apply_new_revision(
                        &note_id,
                        &rel,
                        &text,
                        &hash,
                        RevisionOrigin::External,
                        None,
                    )?;
                    self.audit("external_update", &note_id.to_string(), &rel)?;
                }
            } else {
                let note_id = Uuid::new_v4();
                self.insert_note(&note_id, &rel, &text, &hash, RevisionOrigin::Created)?;
                self.audit("external_create", &note_id.to_string(), &rel)?;
            }
            note_count += 1;
        }
        // Detect files deleted outside the app: tombstone them so they stay recoverable.
        let live: Vec<(String, String)> = self
            .conn
            .prepare("SELECT id, path FROM notes WHERE deleted = 0")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for (id, path) in live {
            // Symlink in place of a note counts as gone: links are never indexed.
            let gone = match self.dir.symlink_metadata(&path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
                Err(e) => {
                    tracing::warn!("scan skipping {path}: {e:#}");
                    continue;
                }
                Ok(md) => md.file_type().is_symlink() || !md.file_type().is_file(),
            };
            if gone {
                let note_id = Uuid::parse_str(&id).unwrap_or_else(|_| Uuid::new_v4());
                self.external_delete(&note_id, &path)?;
                note_count += 1;
            }
        }
        // Purge index rows for notes now covered by exclude rules. The walk
        // above completed (or scan already bailed), so this never runs on an
        // incomplete enumeration.
        let excluded_purged = self.purge_excluded(&excludes)?;
        // Re-resolve every live note's links against the now-complete note set
        // so `[[Note Title]]` targets added later in this scan still resolve.
        self.relink_all()?;
        self.rebuild_graph_edges()?;
        self.apply_link_decisions()?;
        self.build_communities()?;
        if note_count > 0 || excluded_purged > 0 {
            self.set_meta("semantic_dirty", "1")?;
        }
        self.bump_graph_version()?;
        let chunk_count = self.count_chunks()?;
        let (embedded, live_total) = self.live_embedding_counts()?;
        let semantic_stale = self.is_semantic_stale()?;
        Ok(ScanReport {
            changed: note_count,
            total_chunks: chunk_count,
            skipped: walk.skipped,
            excluded_purged,
            skipped_paths: walk.skipped_paths,
            rechunked: 0,
            snapshot: None,
            chunks_embedded: embedded,
            chunks_pending: live_total.saturating_sub(embedded),
            semantic_stale,
        })
    }

    /// Remove index rows for live notes now covered by exclude rules.
    ///
    /// Tombstone-free purge in ONE transaction across every derived table
    /// (notes, chunks, FTS, links in both directions, tags, aliases,
    /// tombstones, revisions, vectors). Files on disk are never touched and
    /// no tombstone is written, so purged notes stay out of `list --deleted`
    /// and `restore`. One `excluded_purge` audit row per note. No schema
    /// change: every delete keys off `note_id`/`path`.
    fn purge_excluded(&mut self, excludes: &ExcludeSet) -> Result<usize> {
        let live: Vec<(String, String)> = self
            .conn
            .prepare("SELECT id, path FROM notes WHERE deleted = 0")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let doomed: Vec<(String, String)> = live
            .into_iter()
            .filter(|(_, path)| excludes.matches_rel(path))
            .collect();
        if doomed.is_empty() {
            return Ok(0);
        }
        {
            let tx = self.write_tx()?;
            for (id, rel) in &doomed {
                Self::remove_note_vectors_tx(&tx, id)?;
                tx.execute("DELETE FROM chunks WHERE note_id = ?1", params![id])?;
                tx.execute("DELETE FROM chunks_fts WHERE note_id = ?1", params![id])?;
                tx.execute("DELETE FROM links WHERE src_note = ?1", params![id])?;
                tx.execute("DELETE FROM links WHERE dest_path = ?1", params![rel])?;
                tx.execute("DELETE FROM tags WHERE note_id = ?1", params![id])?;
                tx.execute("DELETE FROM aliases WHERE note_id = ?1", params![id])?;
                tx.execute("DELETE FROM tombstones WHERE note_id = ?1", params![id])?;
                tx.execute("DELETE FROM revisions WHERE note_id = ?1", params![id])?;
                tx.execute("DELETE FROM notes WHERE id = ?1", params![id])?;
            }
            tx.commit()?;
        }
        for (id, rel) in &doomed {
            self.audit("excluded_purge", id, rel)?;
        }
        Ok(doomed.len())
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
        let origin_s = serde_json::to_string(&origin)?
            .trim_matches('"')
            .to_string();
        let note_dir = rel.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        let superseded = Self::resolve_superseded(note_dir, text).filter(|t| t != rel);
        let tx = self.write_tx()?;
        tx.execute(
            "INSERT INTO notes (id, path, title, content_hash, revision_id, updated_at, deleted, superseded_by) VALUES (?1,?2,?3,?4,?5,?6,0,?7)
             ON CONFLICT(path) DO UPDATE SET title=excluded.title, content_hash=excluded.content_hash, revision_id=excluded.revision_id, updated_at=excluded.updated_at, deleted=0, superseded_by=excluded.superseded_by",
            params![note_id.to_string(), rel, parsed.title, hash, rev_id.to_string(), now, superseded],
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
        let origin_s = serde_json::to_string(&origin)?
            .trim_matches('"')
            .to_string();
        let note_dir = rel.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        let superseded = Self::resolve_superseded(note_dir, text).filter(|t| t != rel);
        let tx = self.write_tx()?;
        tx.execute(
            "UPDATE notes SET title=?1, content_hash=?2, revision_id=?3, updated_at=?4, deleted=0, superseded_by=?6 WHERE id=?5",
            params![parsed.title, hash, rev_id.to_string(), now, note_id.to_string(), superseded],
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
        let note_dir = rel.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        let index = self.title_alias_index()?;
        let links = extract_links_with(note_dir, text, &|raw| index.resolve(raw));
        let tx = self.write_tx()?;
        // Drop stale vectors before their chunk rows disappear (no-op without embed).
        Self::remove_note_vectors_tx(&tx, &note_id.to_string())?;
        tx.execute(
            "DELETE FROM chunks WHERE note_id = ?1",
            params![note_id.to_string()],
        )?;
        tx.execute(
            "DELETE FROM chunks_fts WHERE note_id = ?1",
            params![note_id.to_string()],
        )?;
        tx.execute(
            "DELETE FROM links WHERE src_note = ?1",
            params![note_id.to_string()],
        )?;
        for dest in &links {
            tx.execute(
                "INSERT OR IGNORE INTO links (src_note, dest_path) VALUES (?1, ?2)",
                params![note_id.to_string(), dest],
            )?;
        }
        // Front-matter tags/aliases (storage only; chunk text is untouched).
        let fm = crate::markdown::parse_front_matter(text);
        tx.execute(
            "DELETE FROM tags WHERE note_id = ?1",
            params![note_id.to_string()],
        )?;
        tx.execute(
            "DELETE FROM aliases WHERE note_id = ?1",
            params![note_id.to_string()],
        )?;
        for tag in &fm.tags {
            tx.execute(
                "INSERT OR IGNORE INTO tags (note_id, tag) VALUES (?1, ?2)",
                params![note_id.to_string(), tag],
            )?;
        }
        for alias in &fm.aliases {
            tx.execute(
                "INSERT OR IGNORE INTO aliases (note_id, alias) VALUES (?1, ?2)",
                params![note_id.to_string(), alias],
            )?;
        }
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
        let report = self.rebuild_with_excludes(&[], false)?;
        Ok((report.changed, report.total_chunks))
    }

    /// Full rebuild that preserves identity and history.
    ///
    /// Only derived data is regenerated (`chunks`, `chunks_fts`, `links`,
    /// `tags`, `aliases`, vectors). Never wiped: `notes` (UUIDs, titles,
    /// revision pointers), `revisions`, `tombstones` (+ `.memor/trash/*`
    /// files on disk), `audit`, `meta`.
    ///
    /// Steps: snapshot the DB (aborts before any change on failure), reuse
    /// the normal scan reconciliation verbatim (unchanged files keep UUIDs
    /// and revisions with no audit noise; changed/missing/new files follow
    /// the external-edit paths), re-chunk notes whose stored chunks differ
    /// from a fresh chunking (same note UUID and revision, new chunk IDs),
    /// purge orphan vectors, stamp the chunker marker, and record exactly
    /// one `rebuild` audit row.
    pub fn rebuild_with_excludes(&mut self, extra: &[String], verbose: bool) -> Result<ScanReport> {
        let snapshot = self.snapshot_db()?;
        let mut out = self.scan_with_excludes(extra, verbose)?;
        out.rechunked = self.rechunk_drifted()?;
        // Rechunking may have rewritten links for drifted notes.
        self.rebuild_graph_edges()?;
        #[cfg(feature = "embed")]
        if self.vec_count().unwrap_or(0) > 0 {
            self.rebuild_semantic_edges()?;
        }
        self.apply_link_decisions()?;
        self.build_communities()?;
        self.purge_orphan_vectors()?;
        self.set_meta(CHUNKER_VERSION_KEY, CHUNKER_VERSION)?;
        self.audit(
            "rebuild",
            "",
            &format!(
                "full index rebuild from Markdown (snapshot {})",
                snapshot.display()
            ),
        )?;
        out.snapshot = Some(snapshot);
        Ok(out)
    }

    /// Snapshot the live DB to `.memor/backups/` via `VACUUM INTO` (online,
    /// Windows-safe, compacts as it copies). Keeps the last 3 snapshots,
    /// never the one just taken. Fails before any index change on error.
    pub fn snapshot_db(&self) -> Result<std::path::PathBuf> {
        let dir = self.vault_root.join(".memor/backups");
        std::fs::create_dir_all(&dir)?;
        let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S").to_string();
        let mut n = 0u32;
        let path = loop {
            let name = if n == 0 {
                format!("memor-backup-{stamp}.db")
            } else {
                format!("memor-backup-{stamp}-{n}.db")
            };
            let candidate = dir.join(name);
            if !candidate.exists() {
                break candidate;
            }
            n += 1;
        };
        // VACUUM INTO takes a literal, not a parameter: escape the quote.
        let literal = path.to_string_lossy().replace('\'', "''");
        self.conn
            .execute_batch(&format!("VACUUM INTO '{literal}'"))
            .with_context(|| format!("snapshot db to {}", path.display()))?;
        // Retention: keep the 3 newest (the just-taken snapshot sorts last
        // by construction, so it is never pruned here).
        let mut snaps: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.file_name()
                    .and_then(|f| f.to_str())
                    .map(|f| f.starts_with("memor-backup-") && f.ends_with(".db"))
                    .unwrap_or(false)
            })
            .collect();
        snaps.sort();
        while snaps.len() > 3 {
            let oldest = snaps.remove(0);
            let _ = std::fs::remove_file(&oldest);
        }
        Ok(path)
    }

    /// Re-chunk live notes whose stored chunks differ from a fresh chunking
    /// (chunker drift). Note UUIDs and revisions are preserved: rewritten
    /// chunks point at the note's current revision, no revision or audit
    /// rows are created. Notes with identical chunks keep chunk IDs and
    /// vectors (zero re-embed). Tombstoned, excluded, and unreadable notes
    /// are skipped. Returns the number of notes re-chunked.
    fn rechunk_drifted(&mut self) -> Result<usize> {
        let live: Vec<(String, String, String, String)> = self
            .conn
            .prepare("SELECT id, path, content_hash, revision_id FROM notes WHERE deleted = 0")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let excludes = ExcludeSet::load(&self.vault_root, &[]);
        let mut rechunked = 0;
        for (id, rel, content_hash, revision_id) in live {
            if excludes.matches_rel(&rel) {
                continue;
            }
            let bytes = match self.read_note_bytes(&rel) {
                Ok(b) => b,
                Err(e) => {
                    tracing::warn!("rechunk skipping {rel}: {e:#}");
                    continue;
                }
            };
            if sha256_hex(&bytes) != content_hash {
                // Changed under us (or untracked drift): the next scan
                // reconciles it through the normal external-edit path.
                continue;
            }
            let text = String::from_utf8_lossy(&bytes).to_string();
            let note_id = Uuid::parse_str(&id).unwrap_or_else(|_| Uuid::new_v4());
            let rev_id = Uuid::parse_str(&revision_id).unwrap_or_else(|_| Uuid::new_v4());
            let fresh: Vec<(String, String)> =
                crate::markdown::chunk_note(note_id, rev_id, &text, 1200)
                    .into_iter()
                    .map(|c| {
                        (
                            serde_json::to_string(&c.heading_path).unwrap_or_default(),
                            c.text,
                        )
                    })
                    .collect();
            let stored: Vec<(String, String)> = self
                .conn
                .prepare(
                    "SELECT heading_path, text FROM chunks WHERE note_id = ?1 ORDER BY start_byte",
                )?
                .query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            if stored == fresh {
                continue;
            }
            let title = crate::markdown::parse_note(&text).title;
            self.rewrite_chunks(&note_id, &rev_id, &rel, &title, &text)?;
            rechunked += 1;
        }
        Ok(rechunked)
    }

    /// Re-extract Markdown link targets for every live note and rewrite the
    /// `links` index. Cheap (no chunk or vector work), and it makes `rebuild`
    /// the repair path for stale link rows written by older indexers. Reads
    /// all files first, then writes under one transaction.
    fn relink_all(&mut self) -> Result<usize> {
        let live: Vec<(String, String)> = self
            .conn
            .prepare("SELECT id, path FROM notes WHERE deleted = 0")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let excludes = ExcludeSet::load(&self.vault_root, &[]);
        let index = self.title_alias_index()?;
        let mut prepared: Vec<(String, Vec<String>)> = Vec::with_capacity(live.len());
        for (id, rel) in live {
            if excludes.matches_rel(&rel) {
                continue;
            }
            let bytes = match self.read_note_bytes(&rel) {
                Ok(b) => b,
                Err(e) => {
                    tracing::warn!("relink skipping {rel}: {e:#}");
                    continue;
                }
            };
            let text = String::from_utf8_lossy(&bytes).to_string();
            let note_dir = rel.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
            prepared.push((
                id,
                extract_links_with(note_dir, &text, &|raw| index.resolve(raw)),
            ));
        }
        let tx = self.write_tx()?;
        for (id, links) in &prepared {
            tx.execute("DELETE FROM links WHERE src_note = ?1", params![id])?;
            for dest in links {
                tx.execute(
                    "INSERT OR IGNORE INTO links (src_note, dest_path) VALUES (?1, ?2)",
                    params![id, dest],
                )?;
            }
        }
        tx.commit()?;
        Ok(prepared.len())
    }

    /// Build the unique title/alias resolution index from live notes.
    fn title_alias_index(&self) -> Result<TitleAliasIndex> {
        let notes: Vec<(String, String)> = self
            .conn
            .prepare("SELECT path, title FROM notes WHERE deleted = 0")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let mut paths = HashSet::with_capacity(notes.len());
        let mut candidates: HashMap<String, Option<String>> = HashMap::new();
        for (path, title) in &notes {
            paths.insert(path.clone());
            TitleAliasIndex::add_term(&mut candidates, title, path);
        }
        let aliases: Vec<(String, String)> = self
            .conn
            .prepare(
                "SELECT n.path, a.alias FROM aliases a JOIN notes n ON n.id = a.note_id WHERE n.deleted = 0",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for (path, alias) in &aliases {
            TitleAliasIndex::add_term(&mut candidates, alias, path);
        }
        let term_to_path = candidates
            .into_iter()
            .filter_map(|(term, slot)| slot.map(|path| (term, path)))
            .collect();
        Ok(TitleAliasIndex {
            term_to_path,
            paths,
        })
    }

    /// Delete vector rows with no live chunk (orphans from pre-fix rebuilds
    /// or drift). No-op when the vector tables don't exist. Rebuild calls
    /// this so `vec_count` reconciles with the live chunk count after the
    /// next `embed`.
    fn purge_orphan_vectors(&mut self) -> Result<()> {
        let tables: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('vec_chunks','vec_map')",
            [],
            |r| r.get(0),
        )?;
        if tables != 2 {
            return Ok(());
        }
        // A build without the `embed` feature cannot query the vec0 virtual
        // table. Skip vector maintenance (never delete vectors) rather than
        // failing a rebuild that only needs to repair non-vector data.
        if self
            .conn
            .prepare("SELECT rowid FROM vec_chunks LIMIT 0")
            .is_err()
        {
            tracing::warn!("skip vector purge: sqlite-vec unavailable in this build");
            return Ok(());
        }
        self.conn.execute(
            "DELETE FROM vec_map WHERE chunk_id NOT IN (SELECT id FROM chunks)",
            [],
        )?;
        self.conn.execute(
            "DELETE FROM vec_chunks WHERE rowid NOT IN (SELECT rowid FROM vec_map)",
            [],
        )?;
        Ok(())
    }

    pub fn list_notes(&self, limit: usize) -> Result<Vec<Note>> {
        self.list_notes_sorted(limit, NotesSort::Path)
    }

    pub fn list_notes_sorted(&self, limit: usize, sort: NotesSort) -> Result<Vec<Note>> {
        self.list_notes_sorted_since(limit, sort, None)
    }

    /// Like [`Self::list_notes_sorted`], optionally only notes whose
    /// `updated_at` is strictly after `since` (normalized UTC RFC3339 via
    /// [`normalize_since`]). Delta cursor helper (token audit 2026-12-30).
    pub fn list_notes_sorted_since(
        &self,
        limit: usize,
        sort: NotesSort,
        since: Option<&str>,
    ) -> Result<Vec<Note>> {
        const SELECT: &str =
            "SELECT id, path, title, content_hash, revision_id, updated_at, deleted, superseded_by,
                    (SELECT GROUP_CONCAT(tag, char(9)) FROM tags t WHERE t.note_id = notes.id),
                    (SELECT GROUP_CONCAT(alias, char(9)) FROM aliases a WHERE a.note_id = notes.id)
             FROM notes WHERE deleted = 0";
        let sql = match (sort, since.is_some()) {
            (NotesSort::Path, false) => format!("{SELECT} ORDER BY path LIMIT ?1"),
            (NotesSort::Path, true) => {
                format!("{SELECT} AND updated_at > ?2 ORDER BY path LIMIT ?1")
            }
            // Tiebreak by rowid so identical timestamps are deterministic.
            (NotesSort::Updated, false) => {
                format!("{SELECT} ORDER BY updated_at DESC, rowid DESC LIMIT ?1")
            }
            (NotesSort::Updated, true) => {
                format!(
                    "{SELECT} AND updated_at > ?2 ORDER BY updated_at DESC, rowid DESC LIMIT ?1"
                )
            }
        };
        let mut stmt = self.conn.prepare(&sql)?;
        let map = |r: &rusqlite::Row| -> rusqlite::Result<Note> {
            let id: String = r.get(0)?;
            let rev: String = r.get(4)?;
            let superseded: Option<String> = r.get(7)?;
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
                tags: split_list(r.get::<_, Option<String>>(8)?),
                aliases: split_list(r.get::<_, Option<String>>(9)?),
                is_stale: superseded.is_some(),
                superseded_by: superseded,
            })
        };
        let rows = match since {
            Some(s) => {
                let rows = stmt.query_map(params![limit as i64, s], map)?;
                rows.collect::<std::result::Result<Vec<_>, _>>()?
            }
            None => {
                let rows = stmt.query_map(params![limit as i64], map)?;
                rows.collect::<std::result::Result<Vec<_>, _>>()?
            }
        };
        Ok(rows)
    }

    pub fn read_note_by_path(&self, rel: &str) -> Result<Option<(Note, String)>> {
        let row: Option<NoteRowByPath> = self
                .conn
                .query_row(
                    "SELECT id, title, content_hash, revision_id, updated_at, superseded_by,
                        (SELECT GROUP_CONCAT(tag, char(9)) FROM tags t WHERE t.note_id = notes.id),
                        (SELECT GROUP_CONCAT(alias, char(9)) FROM aliases a WHERE a.note_id = notes.id)
                     FROM notes WHERE path = ?1 AND deleted = 0",
                    params![rel],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                            r.get(7)?,
                        ))
                    },
                )
                .ok();
        let Some((id, title, hash, rev, updated, superseded, tags, aliases)) = row else {
            return Ok(None);
        };
        let text = match self.read_note_bytes(rel) {
            Ok(b) => String::from_utf8_lossy(&b).to_string(),
            // Raced deletion or swapped-in symlink between query and read.
            Err(e) => {
                tracing::warn!("read skipping {rel}: {e:#}");
                return Ok(None);
            }
        };
        Ok(Some((
            Note {
                id: Uuid::parse_str(&id).unwrap_or_else(|_| Uuid::nil()),
                path: rel.to_string(),
                title,
                content_hash: hash,
                revision_id: Uuid::parse_str(&rev).unwrap_or_else(|_| Uuid::nil()),
                updated_at: updated.parse().unwrap_or_else(|_| Utc::now()),
                deleted: false,
                tags: split_list(tags),
                aliases: split_list(aliases),
                is_stale: superseded.is_some(),
                superseded_by: superseded,
            },
            text,
        )))
    }

    pub fn fts_search(&self, query: &str, limit: usize) -> Result<Vec<crate::retrieval::Hit>> {
        let mut stmt = self.conn.prepare(
            "SELECT chunks_fts.chunk_id, chunks_fts.note_id, chunks_fts.title, chunks_fts.heading_path, snippet(chunks_fts, 4, '<mark>', '</mark>', '…', 24) AS snippet, bm25(chunks_fts) AS rank
             FROM chunks_fts JOIN notes n ON n.id = chunks_fts.note_id
             WHERE chunks_fts MATCH ?1 AND n.deleted = 0 ORDER BY rank LIMIT ?2",
        )?;
        let safe = match sanitize_fts_query(query) {
            Some(s) => s,
            // Query reduced to stopwords only: nothing discriminative to match.
            None => return Ok(vec![]),
        };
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
            // Resolve note path + lines + recency + janitor flags for citations/assembly.
            let (path, start_line, end_line, updated_at, content_hash, revision_id, superseded): (
                String,
                u32,
                u32,
                String,
                String,
                String,
                Option<String>,
            ) = self
                .conn
                .query_row(
                    "SELECT n.path, c.start_line, c.end_line, n.updated_at, n.content_hash, n.revision_id, n.superseded_by FROM chunks c JOIN notes n ON n.id = c.note_id WHERE c.id = ?1",
                    params![chunk_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
                )
                .unwrap_or((String::new(), 1, 1, String::new(), String::new(), String::new(), None));
            let backlink_count: usize = self
                .conn
                .query_row(
                    "SELECT COUNT(*) FROM links l JOIN notes s ON s.id = l.src_note WHERE l.dest_path = ?1 AND s.deleted = 0",
                    params![path],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap_or(0) as usize;
            let is_stale = superseded.is_some();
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
                content_hash,
                revision_id,
                sources: vec!["fts".to_string()],
                also_in: Vec::new(),
                more_in_note: 0,
                updated_at,
                backlink_count,
                superseded_by: superseded,
                is_stale,
                conflict_hint: None,
            });
        }
        Ok(hits)
    }

    /// Fetch one chunk's text by chunk ID (for identical-chunk collapse).
    /// Returns `None` when the chunk is gone (deleted/purged mid-search).
    pub fn chunk_text(&self, chunk_id: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT text FROM chunks WHERE id = ?1",
                params![chunk_id],
                |r| r.get(0),
            )
            .ok())
    }

    /// Non-cfg table probe so health reporting works in non-embed builds.
    fn has_vec_map_table(&self) -> Result<bool> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('vec_chunks','vec_map')",
            [],
            |r| r.get(0),
        )?;
        Ok(n == 2)
    }

    /// Chunk totals: (embedded, total). Uses the vector map when present;
    /// in a non-embed build every chunk counts as pending. Counts all rows in
    /// `chunks` so it reconciles with `Status.chunks` and `memor embed`.
    fn live_embedding_counts(&self) -> Result<(usize, usize)> {
        let total: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM chunks", [], |r| r.get(0))?;
        let embedded: i64 = if self.has_vec_map_table()? {
            self.conn.query_row(
                "SELECT COUNT(*) FROM chunks c JOIN vec_map m ON m.chunk_id = c.id",
                [],
                |r| r.get(0),
            )?
        } else {
            0
        };
        Ok((embedded.max(0) as usize, total.max(0) as usize))
    }

    /// True when the semantic layer is absent, dirty, or behind the latest
    /// note changes / pending embeddings.
    pub fn is_semantic_stale(&self) -> Result<bool> {
        let (embedded, total) = self.live_embedding_counts()?;
        if total.saturating_sub(embedded) > 0 {
            return Ok(true);
        }
        if self.get_meta("semantic_dirty")?.as_deref() == Some("1") {
            return Ok(true);
        }
        if total > 0 && self.get_meta("semantic_built_at")?.is_none() {
            return Ok(true);
        }
        Ok(false)
    }

    /// Active (non-rejected) edge counts grouped by layer.
    pub fn active_edges_by_layer(&self) -> Result<std::collections::BTreeMap<String, usize>> {
        let mut out = std::collections::BTreeMap::new();
        let mut stmt = self.conn.prepare(
            "SELECT layer, COUNT(*) FROM edges WHERE status != 'rejected' GROUP BY layer",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        for row in rows {
            let (layer, n) = row?;
            out.insert(layer, n.max(0) as usize);
        }
        Ok(out)
    }

    fn standalone_decisions_path(&self) -> std::path::PathBuf {
        self.vault_root
            .join(".memor")
            .join("standalone-decisions.jsonl")
    }

    /// Read persisted standalone decisions (stable note-id keyed). Malformed
    /// lines are skipped with a warning; later entries for the same note win.
    pub fn read_standalone_decisions(&self) -> Result<Vec<StandaloneDecision>> {
        let path = self.standalone_decisions_path();
        if !path.exists() {
            return Ok(Vec::new());
        }
        let text =
            std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        let mut out: Vec<StandaloneDecision> = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            match serde_json::from_str::<StandaloneDecision>(line) {
                Ok(d) => {
                    out.retain(|x| x.note_id != d.note_id);
                    out.push(d);
                }
                Err(e) => tracing::warn!("skip malformed standalone decision: {e}"),
            }
        }
        Ok(out)
    }

    /// Persist an "intentionally standalone" decision for a live note. Does
    /// not edit the note; idempotent for an already-decided note.
    pub fn mark_standalone(&self, rel: &str, reason: &str) -> Result<StandaloneDecision> {
        check_rel(rel)?;
        let reason = reason.split_whitespace().collect::<Vec<_>>().join(" ");
        if reason.is_empty() {
            bail!("reason is required");
        }
        let Some((note, _)) = self.read_note_by_path(rel)? else {
            bail!("note not found: {rel}");
        };
        let note_id = note.id.to_string();
        if let Some(existing) = self
            .read_standalone_decisions()?
            .into_iter()
            .find(|d| d.note_id == note_id)
        {
            return Ok(existing);
        }
        let decision = StandaloneDecision {
            note_id: note_id.clone(),
            path: rel.to_string(),
            reason,
            at: Utc::now().to_rfc3339(),
        };
        let path = self.standalone_decisions_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("open {}", path.display()))?;
        writeln!(file, "{}", serde_json::to_string(&decision)?)?;
        self.audit(
            "standalone",
            &note_id,
            &format!("{rel} marked intentionally standalone: {}", decision.reason),
        )?;
        Ok(decision)
    }

    /// Compute the per-note orphan state report on demand (no schema change).
    /// `notes` contains only unlinked notes; counts cover all live notes.
    pub fn orphan_report(&self) -> Result<OrphanReport> {
        let (embedded_total, chunks_total) = self.live_embedding_counts()?;
        let pending_chunks = chunks_total.saturating_sub(embedded_total);
        let semantic_stale = self.is_semantic_stale()?;
        let semantic_built_at = self.get_meta("semantic_built_at")?;
        let last_intake_at = self.get_meta("last_intake_at")?;
        let vec_ok = self.has_vec_map_table()?;
        let embedded_expr = if vec_ok {
            "(SELECT COUNT(*) FROM chunks c JOIN vec_map m ON m.chunk_id = c.id WHERE c.note_id = n.id)"
        } else {
            "0"
        };
        let sql = format!(
            "SELECT n.id, n.path, n.title, n.updated_at, \
                    (SELECT COUNT(*) FROM chunks c WHERE c.note_id = n.id), \
                    {embedded_expr} \
             FROM notes n WHERE n.deleted = 0 ORDER BY n.path"
        );
        let rows: Vec<(String, String, String, String, i64, i64)> = self
            .conn
            .prepare(&sql)?
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut degree: HashMap<String, usize> = HashMap::new();
        {
            let mut stmt = self
                .conn
                .prepare("SELECT src_note, dst_note FROM edges WHERE status != 'rejected'")?;
            let edges =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for row in edges {
                let (src, dst) = row?;
                *degree.entry(src).or_default() += 1;
                *degree.entry(dst).or_default() += 1;
            }
        }
        let decisions = self.read_link_decisions()?;
        let standalone: HashMap<String, StandaloneDecision> = self
            .read_standalone_decisions()?
            .into_iter()
            .map(|d| (d.note_id.clone(), d))
            .collect();
        let mut states: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        for key in [
            "candidate",
            "linked",
            "no_candidate",
            "pending",
            "rejected",
            "standalone",
        ] {
            states.insert(key.to_string(), 0);
        }
        let total_notes = rows.len();
        let mut notes: Vec<OrphanNote> = Vec::new();
        for (note_id, path, title, updated_at, total_i, embedded_i) in rows {
            let total = total_i.max(0) as usize;
            let embedded = embedded_i.max(0) as usize;
            let edges = degree.get(&note_id).copied().unwrap_or(0);
            let (state, why) = if edges > 0 {
                ("linked", String::new())
            } else if let Some(d) = standalone.get(&note_id) {
                (
                    "standalone",
                    format!("marked intentionally standalone: {}", d.reason),
                )
            } else if !decisions
                .iter()
                .filter(|d| d.from == path || d.to == path)
                .collect::<Vec<_>>()
                .is_empty()
            {
                let reasons: Vec<&str> = decisions
                    .iter()
                    .filter(|d| d.from == path || d.to == path)
                    .map(|d| d.reason.as_str())
                    .collect();
                (
                    "rejected",
                    format!(
                        "{} rejected link decision(s): {}",
                        reasons.len(),
                        reasons
                            .iter()
                            .take(2)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join("; ")
                    ),
                )
            } else if embedded < total || semantic_stale {
                let mut parts: Vec<String> = Vec::new();
                if embedded < total {
                    parts.push(format!(
                        "{} of {} chunks await embedding",
                        total - embedded,
                        total
                    ));
                }
                if semantic_stale {
                    parts.push(
                        "semantic layer stale (not rebuilt after latest changes)".to_string(),
                    );
                }
                if parts.is_empty() {
                    parts.push("processing pending".to_string());
                }
                ("pending", parts.join("; "))
            } else {
                (
                    "no_candidate",
                    format!(
                        "processed: {embedded}/{total} chunks embedded, semantic current, 0 edges in all layers"
                    ),
                )
            };
            *states.entry(state.to_string()).or_default() += 1;
            if state != "linked" {
                notes.push(OrphanNote {
                    note_id,
                    path,
                    title,
                    state: state.to_string(),
                    why,
                    chunks: total,
                    embedded_chunks: embedded,
                    edges,
                    updated_at,
                });
            }
        }
        let linked = states.get("linked").copied().unwrap_or(0);
        Ok(OrphanReport {
            total_notes,
            orphan_total: total_notes.saturating_sub(linked),
            states,
            notes,
            chunks: chunks_total,
            embedded_chunks: embedded_total,
            pending_chunks,
            semantic_stale,
            semantic_built_at,
            last_intake_at,
        })
    }

    /// Lightweight reliability/freshness snapshot (no filesystem walk, no
    /// orphan report). Used by search, context, status and checkpoints so a
    /// search result can never look authoritative while processing is behind.
    pub fn freshness(&self) -> Result<Freshness> {
        let (embedded, total_live) = self.live_embedding_counts()?;
        let semantic_stale = self.is_semantic_stale()?;
        let lease_active = self.intake_lease_info(INTAKE_LEASE_TTL_MS)?.is_some();
        Ok(Freshness::from_parts(
            embedded,
            total_live,
            semantic_stale,
            self.get_meta("semantic_built_at")?,
            self.get_meta("last_intake_at")?,
            lease_active,
        ))
    }

    /// Try to become the single intake worker for this vault. Returns false
    /// when another non-stale owner holds the lease; stale leases are taken
    /// over. Cooperative across MCP sessions, CLI, watch and serve.
    pub fn try_acquire_intake_lease(&mut self, owner: &str, ttl_ms: i64) -> Result<bool> {
        let now = Utc::now().timestamp_millis();
        let tx = self.write_tx()?;
        let get = |tx: &rusqlite::Transaction<'_>, key: &str| -> Result<Option<String>> {
            Ok(tx
                .query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| {
                    r.get(0)
                })
                .optional()?)
        };
        let existing_owner = get(&tx, "intake_lease_owner")?;
        let heartbeat = get(&tx, "intake_lease_heartbeat")?
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0);
        if let Some(ref o) = existing_owner {
            if o != owner && now.saturating_sub(heartbeat) < ttl_ms {
                return Ok(false);
            }
        }
        let started_at = if existing_owner.as_deref() == Some(owner) {
            get(&tx, "intake_lease_started")?.unwrap_or_else(|| Utc::now().to_rfc3339())
        } else {
            Utc::now().to_rfc3339()
        };
        for (key, value) in [
            ("intake_lease_owner", owner.to_string()),
            ("intake_lease_heartbeat", now.to_string()),
            ("intake_lease_started", started_at),
        ] {
            tx.execute(
                "INSERT INTO meta(key, value) VALUES (?1, ?2) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )?;
        }
        tx.commit()?;
        Ok(true)
    }

    /// Refresh the lease heartbeat; false if the lease was lost/taken over.
    pub fn refresh_intake_lease(&mut self, owner: &str) -> Result<bool> {
        let now = Utc::now().timestamp_millis();
        let tx = self.write_tx()?;
        let existing_owner: Option<String> = tx
            .query_row(
                "SELECT value FROM meta WHERE key = 'intake_lease_owner'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if existing_owner.as_deref() != Some(owner) {
            return Ok(false);
        }
        tx.execute(
            "INSERT INTO meta(key, value) VALUES ('intake_lease_heartbeat', ?1) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![now.to_string()],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Release the lease if this owner still holds it (no-op otherwise).
    pub fn release_intake_lease(&mut self, owner: &str) -> Result<()> {
        let tx = self.write_tx()?;
        let existing_owner: Option<String> = tx
            .query_row(
                "SELECT value FROM meta WHERE key = 'intake_lease_owner'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if existing_owner.as_deref() == Some(owner) {
            tx.execute(
                "DELETE FROM meta WHERE key IN \
                 ('intake_lease_owner','intake_lease_heartbeat','intake_lease_started')",
                [],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Current non-stale lease info, if any.
    pub fn intake_lease_info(&self, ttl_ms: i64) -> Result<Option<IntakeLeaseInfo>> {
        let get = |key: &str| -> Result<Option<String>> {
            Ok(self
                .conn
                .query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| {
                    r.get(0)
                })
                .optional()?)
        };
        let Some(owner) = get("intake_lease_owner")? else {
            return Ok(None);
        };
        let heartbeat = get("intake_lease_heartbeat")?
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0);
        let now = Utc::now().timestamp_millis();
        let age_ms = now.saturating_sub(heartbeat).max(0);
        if age_ms >= ttl_ms {
            return Ok(None);
        }
        let (embedded, total) = self.live_embedding_counts()?;
        Ok(Some(IntakeLeaseInfo {
            owner,
            started_at: get("intake_lease_started")?.unwrap_or_default(),
            heartbeat_at: chrono::DateTime::from_timestamp_millis(heartbeat)
                .map(|t| t.to_rfc3339())
                .unwrap_or_default(),
            age_ms,
            ttl_ms,
            stale: false,
            pending_chunks: total.saturating_sub(embedded),
        }))
    }

    pub fn status(&self) -> Result<Status> {
        let notes: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM notes WHERE deleted = 0", [], |r| {
                    r.get(0)
                })?;
        let chunks: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM chunks", [], |r| r.get(0))?;
        let revisions: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM revisions", [], |r| r.get(0))?;
        let deleted: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM notes WHERE deleted != 0", [], |r| {
                    r.get(0)
                })?;
        let links: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM links", [], |r| r.get(0))?;
        let schema_version: String = self
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'schema_version'",
                [],
                |r| r.get(0),
            )
            .unwrap_or_else(|_| SCHEMA_VERSION.to_string());
        // Skip accounting is recomputed on demand with the shared walker —
        // no new table, no migration.
        let excludes = ExcludeSet::load(&self.vault_root, &[]);
        let skipped = walk_vault(&self.vault_root, &excludes, false)
            .map(|w| w.skipped)
            .unwrap_or_default();
        let (embedded, total_live) = self.live_embedding_counts()?;
        let semantic_stale = self.is_semantic_stale()?;
        let edges_by_layer = self.active_edges_by_layer()?;
        let orphan = self.orphan_report()?;
        let semantic_built_at = self.get_meta("semantic_built_at")?;
        let last_intake_at = orphan.last_intake_at.clone();
        let freshness = Freshness::from_parts(
            embedded,
            total_live,
            semantic_stale,
            semantic_built_at.clone(),
            last_intake_at.clone(),
            self.intake_lease_info(INTAKE_LEASE_TTL_MS)?.is_some(),
        );
        let mut blockers = Vec::new();
        if freshness.chunks_pending > 0 {
            blockers.push(format!(
                "{} of {} chunks pending embedding (semantic search cannot see them)",
                freshness.chunks_pending, freshness.chunks_total
            ));
        }
        if freshness.semantic_stale {
            blockers.push(format!(
                "semantic layer stale (last built: {})",
                semantic_built_at.as_deref().unwrap_or("never")
            ));
        }
        let pending_notes = orphan.states.get("pending").copied().unwrap_or(0);
        if pending_notes > 0 {
            blockers.push(format!("{pending_notes} unlinked notes await processing"));
        }
        let summary = StatusSummary {
            reliable_recall: freshness.reliable_recall,
            verdict: if freshness.reliable_recall {
                "ready"
            } else {
                "needs_processing"
            }
            .to_string(),
            blockers,
            next_action: freshness.next_action.clone(),
            last_intake_at: last_intake_at.clone(),
        };
        Ok(Status {
            summary,
            freshness,
            notes: notes as usize,
            chunks: chunks as usize,
            revisions: revisions as usize,
            deleted: deleted as usize,
            links: links as usize,
            db_size_bytes: self.db_bytes(),
            schema_version,
            skipped,
            chunks_embedded: embedded,
            chunks_pending: total_live.saturating_sub(embedded),
            semantic_stale,
            semantic_built_at,
            edges_by_layer,
            orphan_states: orphan.states,
            orphan_total: orphan.orphan_total,
            last_intake_at,
        })
    }

    /// Cheap counts for the vault switcher / boot: no filesystem walk, no
    /// orphan report, no semantic checks. Safe to call on every vault.
    pub fn quick_counts(&self) -> Result<(usize, usize)> {
        let notes: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM notes WHERE deleted = 0", [], |r| {
                    r.get(0)
                })?;
        let chunks: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM chunks", [], |r| r.get(0))?;
        Ok((notes.max(0) as usize, chunks.max(0) as usize))
    }

    /// On-disk size of the derived database (main + WAL + SHM).
    fn db_bytes(&self) -> u64 {
        let base = self.vault_root.join(".memor").join("memor.db");
        let wal = base.with_extension("db-wal");
        let shm = base.with_extension("db-shm");
        [base, wal, shm]
            .iter()
            .filter_map(|p| std::fs::metadata(p).ok())
            .map(|m| m.len())
            .sum()
    }

    fn count_chunks(&self) -> Result<usize> {
        let n: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM chunks", [], |r| r.get(0))?;
        Ok(n as usize)
    }

    /// Fetch chunk texts for a section (used by read_section).
    pub fn read_section(&self, rel: &str, heading: &str) -> Result<Option<String>> {
        let note_id: Option<String> = self
            .conn
            .query_row(
                "SELECT id FROM notes WHERE path = ?1 AND deleted = 0",
                params![rel],
                |r| r.get(0),
            )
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

    // ---------------- Milestone 2: safe knowledge operations ----------------

    /// Create a note. Fails if the path is already taken (no silent overwrites).
    pub fn create_note(&mut self, rel: &str, content: &str) -> Result<Note> {
        check_rel(rel)?;
        self.require_absent(rel, "note")?;
        if self.note_row(rel)?.is_some() {
            bail!("note already exists: {rel} (refusing to overwrite; use update_note)");
        }
        self.write_note_bytes(rel, content.as_bytes())?;
        let hash = sha256_hex(content.as_bytes());
        let note_id = Uuid::new_v4();
        self.insert_note(&note_id, rel, content, &hash, RevisionOrigin::Created)?;
        self.audit("create", &note_id.to_string(), rel)?;
        self.after_graph_change_touching(&[rel.to_string()], true)?;
        Ok(self.live_note(&note_id.to_string())?.expect("just created"))
    }

    /// Update a note. `expected` (revision ID or sha256) is required and must
    /// match, otherwise a [`Conflict`] is returned and nothing is written.
    pub fn update_note(
        &mut self,
        rel: &str,
        content: &str,
        expected: &str,
        reason: Option<&str>,
    ) -> Result<Note> {
        check_rel(rel)?;
        let row = self
            .note_row(rel)?
            .ok_or_else(|| anyhow!("note not found: {rel}"))?;
        if expected != row.revision_id && expected != row.content_hash {
            let c = Conflict {
                note_id: row.id.clone(),
                path: rel.to_string(),
                expected: expected.to_string(),
                actual_revision: row.revision_id.clone(),
                actual_hash: row.content_hash.clone(),
            };
            self.audit("conflict", &row.id, &c.to_string())?;
            bail!(c);
        }
        let note_id = Uuid::parse_str(&row.id).unwrap_or_else(|_| Uuid::new_v4());
        let old_title: String = self
            .conn
            .query_row(
                "SELECT title FROM notes WHERE id = ?1",
                params![row.id],
                |r| r.get(0),
            )
            .unwrap_or_default();
        let title_changed = crate::markdown::parse_note(content).title != old_title;
        self.require_regular(rel)?;
        self.write_note_bytes(rel, content.as_bytes())?;
        let hash = sha256_hex(content.as_bytes());
        self.apply_new_revision(
            &note_id,
            rel,
            content,
            &hash,
            RevisionOrigin::Updated,
            reason,
        )?;
        self.audit("update", &row.id, rel)?;
        self.after_graph_change_touching(&[rel.to_string()], title_changed)?;
        Ok(self.live_note(&row.id)?.expect("just updated"))
    }

    /// Move/rename a note. The UUID identity is preserved; only the path changes.
    pub fn move_note(&mut self, from: &str, to: &str) -> Result<Note> {
        check_rel(from)?;
        check_rel(to)?;
        if from == to {
            bail!("source and destination are identical: {from}");
        }
        let row = self
            .note_row(from)?
            .ok_or_else(|| anyhow!("note not found: {from}"))?;
        if self.note_row(to)?.is_some() {
            bail!("destination already exists: {to} (refusing to overwrite)");
        }
        self.require_regular(from)?;
        self.require_absent(to, "destination")?;
        if let Some(parent) = std::path::Path::new(to).parent() {
            if !parent.as_os_str().is_empty() {
                self.dir.create_dir_all(parent)?;
            }
        }
        let note_id = Uuid::parse_str(&row.id).unwrap_or_else(|_| Uuid::new_v4());
        self.dir.rename(from, &self.dir, to)?;
        let bytes = self.read_note_bytes(to)?;
        let hash = sha256_hex(&bytes);
        let text = String::from_utf8_lossy(&bytes).to_string();
        let rev_id = Uuid::new_v4();
        let now = Utc::now().to_rfc3339();
        let tx = self.write_tx()?;
        tx.execute(
            "UPDATE notes SET path=?1, content_hash=?2, revision_id=?3, updated_at=?4 WHERE id=?5",
            params![to, hash, rev_id.to_string(), now, row.id],
        )?;
        tx.execute(
            "INSERT INTO revisions (id, note_id, content_hash, created_at, origin, message) VALUES (?1,?2,?3,?4,'moved',NULL)",
            params![rev_id.to_string(), row.id, hash, now],
        )?;
        tx.commit()?;
        let parsed = crate::markdown::parse_note(&text);
        self.rewrite_chunks(&note_id, &rev_id, to, &parsed.title, &text)?;
        self.audit("move", &row.id, &format!("{from} -> {to}"))?;
        self.after_graph_change()?;
        Ok(self.live_note(&row.id)?.expect("just moved"))
    }

    /// Delete a note to a recoverable tombstone. Requires the expected
    /// revision/hash AND explicit confirmation. File content is parked under
    /// `.memor/trash/<note-id>.md`; chunks stay indexed for restore.
    pub fn delete_note(
        &mut self,
        rel: &str,
        expected: &str,
        confirm: bool,
        reason: Option<&str>,
    ) -> Result<Tombstone> {
        check_rel(rel)?;
        if !confirm {
            bail!("delete_note requires explicit confirmation (confirm=true)");
        }
        let row = self
            .note_row(rel)?
            .ok_or_else(|| anyhow!("note not found: {rel}"))?;
        if expected != row.revision_id && expected != row.content_hash {
            let c = Conflict {
                note_id: row.id.clone(),
                path: rel.to_string(),
                expected: expected.to_string(),
                actual_revision: row.revision_id.clone(),
                actual_hash: row.content_hash.clone(),
            };
            self.audit("conflict", &row.id, &c.to_string())?;
            bail!(c);
        }
        let note_id = Uuid::parse_str(&row.id).unwrap_or_else(|_| Uuid::new_v4());
        let trash_rel = self.trash_rel(&note_id);
        self.dir.create_dir_all(".memor/trash")?;
        // A symlink at the note path refuses deletion instead of parking
        // someone else's file into trash.
        if self.ensure_regular_file(rel)? {
            self.dir.rename(rel, &self.dir, &trash_rel)?;
        }
        let now = Utc::now().to_rfc3339();
        let rev_id = Uuid::new_v4();
        let tx = self.write_tx()?;
        tx.execute(
            "UPDATE notes SET deleted=1, revision_id=?1, updated_at=?2 WHERE id=?3",
            params![rev_id.to_string(), now, row.id],
        )?;
        tx.execute(
            "INSERT INTO revisions (id, note_id, content_hash, created_at, origin, message) VALUES (?1,?2,?3,?4,'deleted',?5)",
            params![rev_id.to_string(), row.id, row.content_hash, now, reason],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO tombstones (note_id, previous_revision, previous_hash, previous_path, deleted_at, reason) VALUES (?1,?2,?3,?4,?5,?6)",
            params![row.id, row.revision_id, row.content_hash, rel, now, reason],
        )?;
        tx.commit()?;
        self.audit("delete", &row.id, rel)?;
        self.after_graph_change()?;
        Ok(Tombstone {
            note_id,
            previous_revision: Uuid::parse_str(&row.revision_id).unwrap_or_else(|_| Uuid::nil()),
            previous_hash: row.content_hash,
            previous_path: rel.to_string(),
            deleted_at: Utc::now(),
            reason: reason.map(|s| s.to_string()),
        })
    }

    /// Restore a deleted note from its tombstone.
    pub fn restore_note(&mut self, rel: &str) -> Result<Note> {
        check_rel(rel)?;
        let tomb: Option<(String, String)> = self
            .conn
            .query_row(
                "SELECT t.note_id, t.previous_path FROM tombstones t JOIN notes n ON n.id = t.note_id WHERE t.previous_path = ?1 AND n.deleted != 0",
                params![rel],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();
        let Some((note_id_s, _)) = tomb else {
            bail!("no deleted note to restore at: {rel}");
        };
        let note_id = Uuid::parse_str(&note_id_s).unwrap_or_else(|_| Uuid::new_v4());
        // A symlink swapped in at the restore target (e.g. after an external
        // delete tombstoned the note but left the link on disk) is not user
        // content: unlink it so restore can recreate the regular file.
        // Without this, `require_absent` refuses symlinks and restore fails.
        if let Ok(md) = self.dir.symlink_metadata(rel) {
            if md.file_type().is_symlink() {
                self.dir.remove_file(rel)?;
            }
        }
        self.require_absent(rel, "restore target")?;
        let trash_rel = self.trash_rel(&note_id);
        if let Some(parent) = std::path::Path::new(rel).parent() {
            if !parent.as_os_str().is_empty() {
                self.dir.create_dir_all(parent)?;
            }
        }
        let text = if self.dir.try_exists(&trash_rel).unwrap_or(false) {
            self.dir.rename(&trash_rel, &self.dir, rel)?;
            String::from_utf8_lossy(&self.read_note_bytes(rel)?).to_string()
        } else {
            // Best effort: reassemble from indexed chunks.
            let rebuilt = self.reconstruct_from_chunks(&note_id_s)?;
            self.write_note_bytes(rel, rebuilt.as_bytes())?;
            rebuilt
        };
        let bytes = text.as_bytes();
        let hash = sha256_hex(bytes);
        self.apply_new_revision(&note_id, rel, &text, &hash, RevisionOrigin::Restored, None)?;
        self.conn.execute(
            "DELETE FROM tombstones WHERE note_id = ?1",
            params![note_id_s],
        )?;
        self.audit("restore", &note_id_s, rel)?;
        self.after_graph_change()?;
        Ok(self.live_note(&note_id_s)?.expect("just restored"))
    }

    /// Janitor: mark `old` as superseded by `new` via front-matter edit.
    /// File-canonical: writes `superseded_by:` into the file through CAS
    /// (`update_note` path), so scan/rebuild preserve it and history records it.
    /// Target must be a different live note. Self-links are refused.
    pub fn supersede_note(&mut self, old: &str, new: &str, reason: Option<&str>) -> Result<Note> {
        check_rel(old)?;
        check_rel(new)?;
        if old == new {
            bail!("cannot supersede a note by itself: {old}");
        }
        let old_row = self
            .note_row(old)?
            .ok_or_else(|| anyhow!("note not found: {old}"))?;
        let new_exists: bool = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM notes WHERE path = ?1 AND deleted = 0",
                params![new],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0)
            > 0;
        if !new_exists {
            bail!("supersede target not found or deleted: {new}");
        }
        // Resolve target to vault-relative posix from old's directory.
        let note_dir = old.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        let resolved = crate::markdown::normalize_superseded_target(note_dir, new)
            .ok_or_else(|| anyhow!("invalid supersede target: {new}"))?;
        if resolved == old {
            bail!("cannot supersede a note by itself: {old}");
        }
        let (_, text) = self
            .read_note_by_path(old)?
            .ok_or_else(|| anyhow!("note not found: {old}"))?;
        let updated = crate::markdown::set_superseded_by(&text, Some(&resolved));
        if updated == text {
            // Already set — still audit for timeline visibility.
            self.audit("supersede", &old_row.id, &format!("{old} -> {resolved}"))?;
            return Ok(self.live_note(&old_row.id)?.expect("just superseded"));
        }
        let note = self.update_note(old, &updated, &old_row.revision_id, reason)?;
        self.audit("supersede", &old_row.id, &format!("{old} -> {resolved}"))?;
        Ok(note)
    }

    /// Janitor: clear `superseded_by` (un-stale) via front-matter edit.
    pub fn unsupersede_note(&mut self, rel: &str, reason: Option<&str>) -> Result<Note> {
        check_rel(rel)?;
        let row = self
            .note_row(rel)?
            .ok_or_else(|| anyhow!("note not found: {rel}"))?;
        let (_, text) = self
            .read_note_by_path(rel)?
            .ok_or_else(|| anyhow!("note not found: {rel}"))?;
        let updated = crate::markdown::set_superseded_by(&text, None);
        if updated == text {
            self.audit("unsupersede", &row.id, rel)?;
            return Ok(self.live_note(&row.id)?.expect("just unsuperseded"));
        }
        let note = self.update_note(rel, &updated, &row.revision_id, reason)?;
        self.audit("unsupersede", &row.id, rel)?;
        Ok(note)
    }

    /// Notes linking to `rel` (backlinks), live notes only. Tolerates rows
    /// written by older indexers that resolved `[[notes/x.md]]` from inside
    /// `notes/` as `notes/notes/x.md` (see `graph::resolve_dest`).
    pub fn backlinks(&self, rel: &str) -> Result<Vec<Backlink>> {
        let mut stmt = self.conn.prepare(
            "SELECT n.path, n.title, l.dest_path FROM links l JOIN notes n ON n.id = l.src_note WHERE n.deleted = 0 ORDER BY n.path",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut out: Vec<Backlink> = Vec::new();
        for row in rows {
            let (path, title, dest) = row?;
            if dest == rel || legacy_dest_matches(&path, &dest, rel) {
                out.push(Backlink { path, title });
            }
        }
        out.sort_by(|a, b| a.path.cmp(&b.path));
        out.dedup_by(|a, b| a.path == b.path);
        Ok(out)
    }

    /// All link edges from live source notes: `(src_note_id, dest_path)`.
    /// The read-only graph view resolves `dest_path` against live note paths
    /// and drops dangling targets. No new storage — reads the `links` table.
    pub fn all_links(&self) -> Result<Vec<(String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT l.src_note, l.dest_path FROM links l JOIN notes s ON s.id = l.src_note WHERE s.deleted = 0",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .context("all_links")
    }

    /// Monotonic counter bumped by every graph-affecting mutation. The SSE
    /// endpoint watches it so the UI can refresh without polling, even when
    /// the write happened in another process (MCP stdio server or CLI).
    pub fn graph_version(&self) -> Result<u64> {
        Ok(self
            .get_meta("graph_version")?
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0))
    }

    pub fn bump_graph_version(&self) -> Result<()> {
        let next = self.graph_version()?.saturating_add(1);
        self.set_meta("graph_version", &next.to_string())
    }

    /// Re-extract links for a single note (create/update fast path).
    fn relink_note(&mut self, rel: &str) -> Result<()> {
        let Some(id) = self
            .conn
            .query_row(
                "SELECT id FROM notes WHERE path = ?1 AND deleted = 0",
                params![rel],
                |r| r.get::<_, String>(0),
            )
            .ok()
        else {
            return Ok(());
        };
        let bytes = self.read_note_bytes(rel)?;
        let text = String::from_utf8_lossy(&bytes).to_string();
        let note_dir = rel.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        let index = self.title_alias_index()?;
        let links = crate::markdown::extract_links_with(note_dir, &text, &|raw| index.resolve(raw));
        let tx = self.write_tx()?;
        tx.execute("DELETE FROM links WHERE src_note = ?1", params![id])?;
        for dest in &links {
            tx.execute(
                "INSERT OR IGNORE INTO links (src_note, dest_path) VALUES (?1, ?2)",
                params![id, dest],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Write-through scoped to the notes that changed (create/update).
    fn after_graph_change_touching(&mut self, paths: &[String], scan_inbound: bool) -> Result<()> {
        let t0 = std::time::Instant::now();
        for p in paths {
            self.relink_note(p)?;
        }
        let t1 = std::time::Instant::now();
        self.rebuild_graph_edges_touching(paths, scan_inbound)?;
        let t2 = std::time::Instant::now();
        self.apply_link_decisions()?;
        let t3 = std::time::Instant::now();
        self.build_communities()?;
        self.set_meta("semantic_dirty", "1")?;
        let t4 = std::time::Instant::now();
        if std::env::var_os("MEMOR_WRITE_DEBUG").is_some() {
            eprintln!(
                "write-through(scoped): relink {:?} edges {:?} decisions {:?} communities {:?}",
                t1 - t0,
                t2 - t1,
                t3 - t2,
                t4 - t3
            );
        }
        self.bump_graph_version()
    }

    /// Write-through: bring links, derived edges, rejected-link decisions and
    /// communities up to date immediately after a note mutation, so a new or
    /// edited note appears in the graph without waiting for a scan. Then bump
    /// the version that drives the UI's change stream.
    fn after_graph_change(&mut self) -> Result<()> {
        let t0 = std::time::Instant::now();
        self.relink_all()?;
        let t1 = std::time::Instant::now();
        self.rebuild_graph_edges()?;
        let t2 = std::time::Instant::now();
        self.apply_link_decisions()?;
        let t3 = std::time::Instant::now();
        self.build_communities()?;
        self.set_meta("semantic_dirty", "1")?;
        let t4 = std::time::Instant::now();
        if std::env::var_os("MEMOR_WRITE_DEBUG").is_some() {
            eprintln!(
                "write-through: relink {:?} edges {:?} decisions {:?} communities {:?}",
                t1 - t0,
                t2 - t1,
                t3 - t2,
                t4 - t3
            );
        }
        self.bump_graph_version()
    }

    /// Derived graph layer for the read-only API: edges joined with their
    /// evidence spans. Empty until a scan/rebuild has built the layer.
    pub fn graph_edges(&self) -> Result<Vec<EdgeRecord>> {
        let mut evidence: HashMap<i64, Vec<EdgeEvidence>> = HashMap::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT edge_id, start_line, end_line FROM edge_evidence ORDER BY edge_id",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    EdgeEvidence {
                        start_line: r.get(1)?,
                        end_line: r.get(2)?,
                    },
                ))
            })?;
            for row in rows {
                let (id, ev) = row?;
                evidence.entry(id).or_default().push(ev);
            }
        }
        let mut stmt = self.conn.prepare(
            "SELECT id, src_note, dst_note, src_path, dst_path, layer, kind, weight, confidence, method, src_rev, dst_rev, status FROM edges ORDER BY id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                EdgeRecord {
                    src_note: r.get(1)?,
                    dst_note: r.get(2)?,
                    src_path: r.get(3)?,
                    dst_path: r.get(4)?,
                    layer: r.get(5)?,
                    kind: r.get(6)?,
                    weight: r.get(7)?,
                    confidence: r.get(8)?,
                    method: r.get(9)?,
                    src_rev: r.get(10)?,
                    dst_rev: r.get(11)?,
                    status: r.get(12)?,
                    evidence: Vec::new(),
                },
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, mut edge) = row?;
            edge.evidence = evidence.remove(&id).unwrap_or_default();
            out.push(edge);
        }
        Ok(out)
    }

    /// Recompute the derived graph layer: explicit edges (resolved notes and
    /// ghost targets) plus lexical edges from unique title/alias mentions.
    /// One transaction; called by scan and rebuild so the layer is rebuildable.
    pub fn rebuild_graph_edges(&mut self) -> Result<usize> {
        self.rebuild_graph_edges_scope(None, true)
    }

    /// Rebuild derived edges for only the pairs that touch `paths` (create /
    /// update of a single note). Every other edge is left untouched, so the
    /// cost no longer scales with the whole vault on a write.
    fn rebuild_graph_edges_touching(
        &mut self,
        paths: &[String],
        scan_inbound: bool,
    ) -> Result<usize> {
        let touched: HashSet<String> = paths.iter().cloned().collect();
        self.rebuild_graph_edges_scope(Some(&touched), scan_inbound)
    }

    fn rebuild_graph_edges_scope(
        &mut self,
        touched: Option<&HashSet<String>>,
        scan_inbound: bool,
    ) -> Result<usize> {
        #[derive(Clone)]
        struct Draft {
            src_id: String,
            dst_id: String,
            src_path: String,
            dst_path: String,
            layer: &'static str,
            kind: &'static str,
            weight: f64,
            confidence: f64,
            method: String,
            src_rev: String,
            dst_rev: Option<String>,
            evidence: Vec<(u32, u32)>,
        }

        let notes: Vec<(String, String, String, String)> = self
            .conn
            .prepare(
                "SELECT id, path, title, revision_id FROM notes WHERE deleted = 0 ORDER BY path",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut live_path: HashMap<String, (String, String)> = HashMap::new();
        let mut by_id: HashMap<String, (String, String)> = HashMap::new();
        let mut texts: Vec<(String, String, String, String)> = Vec::with_capacity(notes.len());
        for (id, path, title, rev) in notes {
            live_path.insert(path.clone(), (id.clone(), rev.clone()));
            by_id.insert(id.clone(), (path.clone(), rev.clone()));
            // A scoped update with an unchanged title only needs the changed
            // note's own text; inbound mentions of it cannot have moved.
            if let Some(t) = touched {
                if !scan_inbound && !t.contains(path.as_str()) {
                    continue;
                }
            }
            match self.read_note_bytes(&path) {
                Ok(bytes) => {
                    let text = String::from_utf8_lossy(&bytes).to_string();
                    texts.push((id, path, title, text));
                }
                Err(e) => tracing::warn!("graph skipping {path}: {e:#}"),
            }
        }

        // Unique mention terms (>= 8 chars): key -> (display, path, method).
        let mut candidates: HashMap<String, Option<(String, String, String)>> = HashMap::new();
        let mut add_term = |raw: &str, path: &str, method: &str| {
            let display = raw.split_whitespace().collect::<Vec<_>>().join(" ");
            let key = display.to_ascii_lowercase();
            if key.chars().count() < 8 || !live_path.contains_key(path) {
                return;
            }
            let value = (display, path.to_string(), method.to_string());
            match candidates.get_mut(&key) {
                None => {
                    candidates.insert(key, Some(value));
                }
                Some(slot) => {
                    if slot.as_ref().map(|(_, p, _)| p.as_str()) != Some(path) {
                        *slot = None;
                    }
                }
            }
        };
        for (_, path, title, _) in &texts {
            add_term(title, path, "title-mention");
        }
        let aliases: Vec<(String, String)> = self
            .conn
            .prepare("SELECT n.path, a.alias FROM aliases a JOIN notes n ON n.id = a.note_id WHERE n.deleted = 0")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for (path, alias) in &aliases {
            add_term(alias, path, "alias-mention");
        }

        type Key = (String, String, &'static str, &'static str);
        let mut drafts: HashMap<Key, Draft> = HashMap::new();
        let mut explicit_pairs: HashSet<(String, String)> = HashSet::new();

        let links: Vec<(String, String)> = self
            .conn
            .prepare("SELECT l.src_note, l.dest_path FROM links l JOIN notes s ON s.id = l.src_note WHERE s.deleted = 0")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for (src_id, dest_path) in links {
            let Some((src_path, src_rev)) = by_id.get(&src_id) else {
                continue;
            };
            let src_dir = src_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
            let resolved = if live_path.contains_key(&dest_path) {
                Some(dest_path.clone())
            } else if !src_dir.is_empty() {
                dest_path
                    .strip_prefix(src_dir)
                    .and_then(|r| r.strip_prefix('/'))
                    .filter(|r| live_path.contains_key(*r))
                    .map(|r| r.to_string())
            } else {
                None
            };
            let (dst_id, dst_path, dst_rev) = match resolved {
                Some(path) => {
                    let (id, rev) = &live_path[&path];
                    (id.clone(), path, Some(rev.clone()))
                }
                None => (format!("ghost:{dest_path}"), dest_path.clone(), None),
            };
            if let Some(t) = touched {
                if !t.contains(src_path.as_str()) && !t.contains(dst_path.as_str()) {
                    continue;
                }
            }
            let pair = if src_id <= dst_id {
                (src_id.clone(), dst_id.clone())
            } else {
                (dst_id.clone(), src_id.clone())
            };
            explicit_pairs.insert(pair.clone());
            // Explicit links are directed: a->b and b->a both survive.
            // (`explicit_pairs` above stays unordered solely to suppress
            // lexical duplicates of an authored link.)
            drafts
                .entry((src_id.clone(), dst_id.clone(), "explicit", "link"))
                .or_insert(Draft {
                    src_id,
                    dst_id,
                    src_path: src_path.clone(),
                    dst_path,
                    layer: "explicit",
                    kind: "link",
                    weight: 1.0,
                    confidence: 1.0,
                    method: "explicit".to_string(),
                    src_rev: src_rev.clone(),
                    dst_rev,
                    evidence: Vec::new(),
                });
        }

        // Lexical scan: one pass per note instead of (term x note) with a
        // fresh lowercase allocation per line. Candidates are indexed by the
        // first alphanumeric token of their needle, which is always present as
        // a standalone token in a line that contains the whole phrase, so the
        // candidate set checked per line stays tiny. On a 285-note vault this
        // cut the derived-edge rebuild from ~2.7 s to tens of milliseconds.
        struct Cand {
            display: String,
            needle: String,
            target_path: String,
            method: String,
        }
        let cands: Vec<Cand> = candidates
            .values()
            .filter_map(|v| v.as_ref())
            .map(|(display, path, method)| Cand {
                display: display.clone(),
                needle: display
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .to_lowercase(),
                target_path: path.clone(),
                method: method.clone(),
            })
            .collect();
        fn first_token(s: &str) -> Option<&str> {
            s.split(|c: char| !c.is_alphanumeric())
                .find(|tok| !tok.is_empty())
        }
        let mut by_first: HashMap<&str, Vec<usize>> = HashMap::new();
        let mut by_first_touched: HashMap<&str, Vec<usize>> = HashMap::new();
        for (ci, c) in cands.iter().enumerate() {
            let Some(tok) = first_token(&c.needle) else {
                continue;
            };
            by_first.entry(tok).or_default().push(ci);
            if touched.is_some_and(|t| t.contains(&c.target_path)) {
                by_first_touched.entry(tok).or_default().push(ci);
            }
        }

        for (src_id, src_path, _, src_text) in &texts {
            // In a scoped rebuild only the touched notes contribute outgoing
            // lexical edges; every other note is checked solely against the
            // touched notes' titles (incoming edges).
            let src_touched = touched.is_none_or(|t| t.contains(src_path.as_str()));
            let index: &HashMap<&str, Vec<usize>> = if src_touched {
                &by_first
            } else {
                &by_first_touched
            };
            if index.is_empty() {
                continue;
            }
            let lower = src_text.to_lowercase();
            let mut hits: HashMap<usize, Vec<(u32, u32)>> = HashMap::new();
            for (ln, line) in lower.split('\n').enumerate() {
                let mut seen: HashSet<&str> = HashSet::new();
                for tok in line
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|tok| !tok.is_empty())
                {
                    if !seen.insert(tok) {
                        continue;
                    }
                    let Some(list) = index.get(tok) else {
                        continue;
                    };
                    if list.is_empty() {
                        continue;
                    }
                    for &ci in list {
                        if crate::markdown::contains_mention(line, &cands[ci].needle) {
                            let l = (ln + 1) as u32;
                            hits.entry(ci).or_default().push((l, l));
                        }
                    }
                }
            }
            if hits.is_empty() {
                continue;
            }
            let Some((_, src_rev)) = by_id.get(src_id) else {
                continue;
            };
            for (ci, lines) in hits {
                let cand = &cands[ci];
                let Some((target_id, target_rev)) = live_path.get(&cand.target_path) else {
                    continue;
                };
                if src_id == target_id {
                    continue;
                }
                let pair = if src_id <= target_id {
                    (src_id.clone(), target_id.clone())
                } else {
                    (target_id.clone(), src_id.clone())
                };
                if explicit_pairs.contains(&pair) {
                    continue;
                }
                let (weight, confidence) = if cand.method == "title-mention" {
                    (0.6, 0.7)
                } else {
                    (0.5, 0.6)
                };
                let evidence: Vec<(u32, u32)> = lines.iter().take(5).copied().collect();
                let draft = Draft {
                    src_id: src_id.clone(),
                    dst_id: target_id.clone(),
                    src_path: src_path.clone(),
                    dst_path: cand.target_path.clone(),
                    layer: "lexical",
                    kind: "mention",
                    weight,
                    confidence,
                    method: cand.method.clone(),
                    src_rev: src_rev.clone(),
                    dst_rev: Some(target_rev.clone()),
                    evidence,
                };
                let dkey = (pair.0, pair.1, "lexical", "mention");
                match drafts.get_mut(&dkey) {
                    Some(existing) => {
                        if cand.method == "title-mention" && existing.method == "alias-mention" {
                            *existing = draft;
                        }
                    }
                    None => {
                        drafts.insert(dkey, draft);
                    }
                }
                // keep the candidate borrow short
                let _ = &cand.display;
            }
        }

        // Citation tier (Phase 2): deterministic authorial references that are
        // neither Markdown links nor full-title mentions. Two sources:
        //   1. unique Markdown filenames (`foo.md`, stem >= 8 chars) appearing
        //      with word-boundary matching. Requiring the `.md` suffix avoids
        //      English-word false positives like "deployment" -> DEPLOYMENT.md;
        //   2. decision IDs (D-127) resolving to ONE definition site, where a
        //      definition is a heading containing the id or a table row whose
        //      first cell is exactly the id. Multiple candidate sites prefer a
        //      single decision-path enumerator; otherwise the id is ambiguous
        //      and produces no edge.
        // Derived and proposed only; never written into notes.
        let mut citation_terms: HashMap<String, Option<(String, String, String)>> = HashMap::new();
        {
            let mut add_cit = |raw: &str, path: &str, method: &str| {
                let display = raw.trim().to_string();
                let key = display.to_ascii_lowercase();
                if display.is_empty() || !live_path.contains_key(path) {
                    return;
                }
                let value = (display, path.to_string(), method.to_string());
                match citation_terms.get_mut(&key) {
                    None => {
                        citation_terms.insert(key, Some(value));
                    }
                    Some(slot) => {
                        if slot.as_ref().map(|(_, p, _)| p.as_str()) != Some(path) {
                            *slot = None;
                        }
                    }
                }
            };
            for path in live_path.keys() {
                let base = path.rsplit('/').next().unwrap_or(path);
                if let Some(stem) = base.strip_suffix(".md") {
                    if stem.chars().count() >= 8 {
                        add_cit(base, path, "basename-citation");
                    }
                }
            }
            let mut def_sites: HashMap<String, HashSet<String>> = HashMap::new();
            let mut stmt = self.conn.prepare(
                "SELECT n.path, c.heading_path, c.text FROM chunks c JOIN notes n ON n.id = c.note_id WHERE n.deleted = 0",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;
            for row in rows {
                let (path, heading_json, text) = row?;
                if let Ok(headings) = serde_json::from_str::<Vec<String>>(&heading_json) {
                    for h in headings {
                        for id in crate::markdown::extract_decision_ids(&h) {
                            def_sites.entry(id).or_default().insert(path.clone());
                        }
                    }
                }
                for line in text.lines() {
                    let t = line.trim();
                    let Some(rest) = t.strip_prefix('|') else {
                        continue;
                    };
                    let first = rest.split('|').next().unwrap_or("").trim();
                    let ids = crate::markdown::extract_decision_ids(first);
                    if ids.len() == 1 {
                        let cleaned =
                            first.trim_matches(|c: char| c == '`' || c == '*' || c.is_whitespace());
                        if cleaned.eq_ignore_ascii_case(&ids[0]) {
                            def_sites
                                .entry(ids[0].clone())
                                .or_default()
                                .insert(path.clone());
                        }
                    }
                }
            }
            drop(stmt);
            for (id, sites) in def_sites {
                let chosen = if sites.len() == 1 {
                    sites.iter().next().cloned()
                } else {
                    let preferred: Vec<&String> = sites
                        .iter()
                        .filter(|p| p.to_ascii_lowercase().contains("decision"))
                        .collect();
                    if preferred.len() == 1 {
                        Some(preferred[0].clone())
                    } else {
                        None
                    }
                };
                if let Some(path) = chosen {
                    add_cit(&id, &path, "decision-id-citation");
                }
            }
        }
        struct CitCand {
            needle: String,
            target_path: String,
            method: String,
        }
        let cit_cands: Vec<CitCand> = citation_terms
            .values()
            .filter_map(|v| v.as_ref())
            .map(|(display, path, method)| CitCand {
                needle: display.to_lowercase(),
                target_path: path.clone(),
                method: method.clone(),
            })
            .collect();
        let mut cit_by_first: HashMap<&str, Vec<usize>> = HashMap::new();
        let mut cit_by_first_touched: HashMap<&str, Vec<usize>> = HashMap::new();
        for (ci, c) in cit_cands.iter().enumerate() {
            let Some(tok) = first_token(&c.needle) else {
                continue;
            };
            cit_by_first.entry(tok).or_default().push(ci);
            if touched.is_some_and(|t| t.contains(&c.target_path)) {
                cit_by_first_touched.entry(tok).or_default().push(ci);
            }
        }
        if !cit_cands.is_empty() {
            for (src_id, src_path, _, src_text) in &texts {
                let src_touched = touched.is_none_or(|t| t.contains(src_path.as_str()));
                let index: &HashMap<&str, Vec<usize>> = if src_touched {
                    &cit_by_first
                } else {
                    &cit_by_first_touched
                };
                if index.is_empty() {
                    continue;
                }
                let lower = src_text.to_lowercase();
                let mut hits: HashMap<usize, Vec<(u32, u32)>> = HashMap::new();
                let mut in_fence = false;
                for (ln, line) in lower.split('\n').enumerate() {
                    let trimmed = line.trim_start();
                    if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                        in_fence = !in_fence;
                        continue;
                    }
                    if in_fence {
                        continue;
                    }
                    let mut seen: HashSet<&str> = HashSet::new();
                    for tok in line
                        .split(|c: char| !c.is_alphanumeric())
                        .filter(|tok| !tok.is_empty())
                    {
                        if !seen.insert(tok) {
                            continue;
                        }
                        let Some(list) = index.get(tok) else { continue };
                        for &ci in list {
                            if crate::markdown::contains_mention(line, &cit_cands[ci].needle) {
                                let l = (ln + 1) as u32;
                                hits.entry(ci).or_default().push((l, l));
                            }
                        }
                    }
                }
                if hits.is_empty() {
                    continue;
                }
                let Some((_, src_rev)) = by_id.get(src_id) else {
                    continue;
                };
                for (ci, lines) in hits {
                    let cand = &cit_cands[ci];
                    let Some((target_id, target_rev)) = live_path.get(&cand.target_path) else {
                        continue;
                    };
                    if src_id == target_id {
                        continue;
                    }
                    let pair = if src_id <= target_id {
                        (src_id.clone(), target_id.clone())
                    } else {
                        (target_id.clone(), src_id.clone())
                    };
                    if explicit_pairs.contains(&pair) {
                        continue;
                    }
                    let (weight, confidence) = if cand.method == "decision-id-citation" {
                        (0.75, 0.70)
                    } else {
                        (0.70, 0.65)
                    };
                    let evidence: Vec<(u32, u32)> = lines.iter().take(5).copied().collect();
                    let draft = Draft {
                        src_id: src_id.clone(),
                        dst_id: target_id.clone(),
                        src_path: src_path.clone(),
                        dst_path: cand.target_path.clone(),
                        layer: "citation",
                        kind: "cites",
                        weight,
                        confidence,
                        method: cand.method.clone(),
                        src_rev: src_rev.clone(),
                        dst_rev: Some(target_rev.clone()),
                        evidence,
                    };
                    let dkey = (pair.0, pair.1, "citation", "cites");
                    drafts.entry(dkey).or_insert(draft);
                }
            }
        }

        let mut ordered: Vec<&Draft> = drafts.values().collect();
        ordered.sort_by(|a, b| {
            (a.layer, a.src_path.as_str(), a.dst_path.as_str()).cmp(&(
                b.layer,
                b.src_path.as_str(),
                b.dst_path.as_str(),
            ))
        });

        let tx = self.write_tx()?;
        // Preserve the semantic layer: only the explicit/lexical layers are
        // regenerated here. `rebuild` recomputes semantic separately.
        match touched {
            None => {
                tx.execute(
                    "DELETE FROM edge_evidence WHERE edge_id IN (SELECT id FROM edges WHERE layer IN ('explicit','lexical','citation'))",
                    [],
                )?;
                tx.execute(
                    "DELETE FROM edges WHERE layer IN ('explicit','lexical','citation')",
                    [],
                )?;
            }
            Some(t) => {
                for p in t {
                    tx.execute(
                        "DELETE FROM edge_evidence WHERE edge_id IN (SELECT id FROM edges WHERE layer IN ('explicit','lexical','citation') AND (src_path = ?1 OR dst_path = ?1))",
                        params![p],
                    )?;
                    tx.execute(
                        "DELETE FROM edges WHERE layer IN ('explicit','lexical','citation') AND (src_path = ?1 OR dst_path = ?1)",
                        params![p],
                    )?;
                }
            }
        }
        for d in &ordered {
            tx.execute(
                "INSERT INTO edges (src_note, dst_note, src_path, dst_path, layer, kind, weight, confidence, method, src_rev, dst_rev, status) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 'derived')",
                params![
                    &d.src_id,
                    &d.dst_id,
                    &d.src_path,
                    &d.dst_path,
                    d.layer,
                    d.kind,
                    d.weight,
                    d.confidence,
                    &d.method,
                    &d.src_rev,
                    d.dst_rev.as_deref(),
                ],
            )?;
            let edge_id = tx.last_insert_rowid();
            for (start, end) in &d.evidence {
                tx.execute(
                    "INSERT INTO edge_evidence (edge_id, chunk_id, start_line, end_line) VALUES (?1, NULL, ?2, ?3)",
                    params![edge_id, start, end],
                )?;
            }
        }
        tx.commit()?;
        Ok(ordered.len())
    }

    /// Edge counts by layer, for `memor graph status`.
    pub fn graph_layer_counts(&self) -> Result<Vec<(String, usize)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT layer, COUNT(*) FROM edges GROUP BY layer ORDER BY layer")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (layer, count) = row?;
            out.push((layer, count as usize));
        }
        Ok(out)
    }

    /// Recompute semantic edges from stored chunk vectors (embed build only).
    /// Drops heading-only/front-matter stub chunks when a note has real prose,
    /// downweights high-DF boilerplate headings, separates near-duplicates as
    /// `overlap` (so they do not consume topical neighbour slots), and ranks
    /// remaining pairs by multi-chunk CSLS. Strong = mutual top-5 above a margin;
    /// weak = near-reciprocal top-3/7 above a smaller margin. The best chunk
    /// pair is stored as evidence.
    #[cfg(feature = "embed")]
    pub fn rebuild_semantic_edges(&mut self) -> Result<usize> {
        use rusqlite::types::Value;

        struct RawChunk {
            rowid: i64,
            chunk_id: String,
            note_id: String,
            start: u32,
            end: u32,
            prose_words: usize,
            leaf_heading: Option<String>,
        }
        struct Cv {
            chunk_id: String,
            note_idx: usize,
            start: u32,
            end: u32,
            spec: f64,
            v: Vec<f32>,
        }
        struct PairCand {
            u: usize,
            v: usize,
            pair_sim: f64,
            best_raw: f64,
            best_ci: usize,
            best_cj: usize,
            is_overlap: bool,
        }

        let mut notes: Vec<(String, String, String)> = self
            .conn
            .prepare("SELECT id, path, revision_id FROM notes WHERE deleted = 0")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        notes.sort_by(|a, b| a.0.cmp(&b.0));
        let note_idx_by_id: HashMap<&str, usize> = notes
            .iter()
            .enumerate()
            .map(|(i, (id, _, _))| (id.as_str(), i))
            .collect();

        let raw_rows: Vec<RawChunk> = self
            .conn
            .prepare(
                "SELECT m.rowid, m.chunk_id, c.note_id, c.start_line, c.end_line, c.heading_path, c.text
                 FROM vec_map m JOIN chunks c ON c.id = m.chunk_id
                 JOIN notes n ON n.id = c.note_id
                 WHERE n.deleted = 0 ORDER BY m.rowid",
            )?
            .query_map([], |r| {
                let heading_json: String = r.get(5)?;
                let text: String = r.get(6)?;
                let (prose_words, leaf_heading) = chunk_prose_stats(&text, &heading_json);
                Ok(RawChunk {
                    rowid: r.get(0)?,
                    chunk_id: r.get(1)?,
                    note_id: r.get(2)?,
                    start: r.get(3)?,
                    end: r.get(4)?,
                    prose_words,
                    leaf_heading,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut max_words_per_note = vec![0usize; notes.len()];
        let mut heading_notes: HashMap<String, HashSet<usize>> = HashMap::new();
        for rc in &raw_rows {
            if let Some(&ni) = note_idx_by_id.get(rc.note_id.as_str()) {
                max_words_per_note[ni] = max_words_per_note[ni].max(rc.prose_words);
                if let Some(h) = &rc.leaf_heading {
                    heading_notes.entry(h.clone()).or_default().insert(ni);
                }
            }
        }

        let mut cvs: Vec<Cv> = Vec::with_capacity(raw_rows.len());
        let mut note_chunks: Vec<Vec<usize>> = vec![Vec::new(); notes.len()];
        for rc in raw_rows {
            let Some(&ni) = note_idx_by_id.get(rc.note_id.as_str()) else {
                continue;
            };
            // Drop heading-only/front-matter stubs when the note has real prose.
            if max_words_per_note[ni] >= 10 && rc.prose_words < 6 {
                continue;
            }
            let value: Value = match self.conn.query_row(
                "SELECT embedding FROM vec_chunks WHERE rowid = ?1",
                params![rc.rowid],
                |r| r.get(0),
            ) {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!("semantic skipping rowid {}: {e}", rc.rowid);
                    continue;
                }
            };
            let Some(mut v) = decode_embedding(&value) else {
                continue;
            };
            if v.len() != 384 {
                continue;
            }
            let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-9);
            for x in &mut v {
                *x /= norm;
            }
            let df = rc
                .leaf_heading
                .as_ref()
                .and_then(|h| heading_notes.get(h))
                .map_or(1, HashSet::len);
            let df_factor = if df >= 3 {
                (1.0 / (1.0 + 0.08 * (df - 2) as f64)).max(0.76)
            } else {
                1.0
            };
            let len_factor = if max_words_per_note[ni] >= 25 && rc.prose_words < 20 {
                0.84 + 0.16 * (rc.prose_words as f64 / 20.0)
            } else {
                1.0
            };
            let idx = cvs.len();
            cvs.push(Cv {
                chunk_id: rc.chunk_id,
                note_idx: ni,
                start: rc.start,
                end: rc.end,
                spec: df_factor * len_factor,
                v,
            });
            note_chunks[ni].push(idx);
        }

        // Explicit pairs are known; the semantic layer adds discovery only.
        let mut explicit: HashSet<(usize, usize)> = HashSet::new();
        let pairs: Vec<(String, String)> = self
            .conn
            .prepare("SELECT src_note, dst_note FROM edges WHERE layer = 'explicit'")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for (a, b) in pairs {
            if let (Some(&ia), Some(&ib)) = (
                note_idx_by_id.get(a.as_str()),
                note_idx_by_id.get(b.as_str()),
            ) {
                let key = if ia <= ib { (ia, ib) } else { (ib, ia) };
                explicit.insert(key);
            }
        }

        let model = self
            .get_meta("embedding_model")?
            .unwrap_or_else(|| "unknown".to_string());
        let is_stub = model == "stub-hashing-384";

        // Per-note-pair chunk evidence: best weighted pair + raw best, with
        // symmetric top-3 means for multi-chunk aggregation.
        let mut cands: Vec<PairCand> = Vec::new();
        for u in 0..notes.len() {
            let cu = &note_chunks[u];
            if cu.is_empty() {
                continue;
            }
            for (v, cv) in note_chunks.iter().enumerate().skip(u + 1) {
                if cv.is_empty() {
                    continue;
                }

                let mut max_raw_u = vec![f64::NEG_INFINITY; cu.len()];
                let mut max_ws_u = vec![f64::NEG_INFINITY; cu.len()];
                let mut max_raw_v = vec![f64::NEG_INFINITY; cv.len()];
                let mut max_ws_v = vec![f64::NEG_INFINITY; cv.len()];
                let mut best_ws = f64::NEG_INFINITY;
                let mut best_raw = f64::NEG_INFINITY;
                let mut best_ci = cu[0];
                let mut best_cj = cv[0];

                for (li, &ci) in cu.iter().enumerate() {
                    let c_i = &cvs[ci];
                    for (lj, &cj) in cv.iter().enumerate() {
                        let c_j = &cvs[cj];
                        let mut dot = 0f32;
                        for (x, y) in c_i.v.iter().zip(c_j.v.iter()) {
                            dot += x * y;
                        }
                        let raw = dot as f64;
                        let ws = raw * c_i.spec * c_j.spec;
                        if raw > max_raw_u[li] {
                            max_raw_u[li] = raw;
                        }
                        if ws > max_ws_u[li] {
                            max_ws_u[li] = ws;
                        }
                        if raw > max_raw_v[lj] {
                            max_raw_v[lj] = raw;
                        }
                        if ws > max_ws_v[lj] {
                            max_ws_v[lj] = ws;
                        }
                        if ws > best_ws {
                            best_ws = ws;
                            best_raw = raw;
                            best_ci = ci;
                            best_cj = cj;
                        }
                    }
                }

                let min_len = cu.len().min(cv.len());
                let mean_raw_small = if cu.len() <= cv.len() {
                    max_raw_u.iter().sum::<f64>() / cu.len() as f64
                } else {
                    max_raw_v.iter().sum::<f64>() / cv.len() as f64
                };
                let is_overlap = !is_stub
                    && ((min_len >= 2 && mean_raw_small >= 0.90)
                        || (min_len == 1 && best_raw >= 0.965));

                max_ws_u.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
                max_ws_v.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
                let m = 3.min(min_len);
                let top_u = max_ws_u[..m].iter().sum::<f64>() / m as f64;
                let top_v = max_ws_v[..m].iter().sum::<f64>() / m as f64;
                let sym_top = 0.5 * (top_u + top_v);
                let pair_sim = 0.55 * best_ws + 0.45 * sym_top;

                cands.push(PairCand {
                    u,
                    v,
                    pair_sim,
                    best_raw,
                    best_ci,
                    best_cj,
                    is_overlap,
                });
            }
        }

        // CSLS over non-overlap candidates, so duplicate imports do not
        // distort r(note) or consume topical neighbour slots.
        let mut neigh: Vec<Vec<f64>> = vec![Vec::new(); notes.len()];
        for c in &cands {
            if !c.is_overlap {
                neigh[c.u].push(c.pair_sim);
                neigh[c.v].push(c.pair_sim);
            }
        }
        let mut rstat = vec![0.0f64; notes.len()];
        for (ni, list) in neigh.iter_mut().enumerate() {
            list.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
            let take = list.len().min(10);
            if take > 0 {
                rstat[ni] = list[..take].iter().sum::<f64>() / take as f64;
            }
        }
        let real_embed = !is_stub && rstat.iter().copied().fold(0.0f64, f64::max) > 0.25;

        // Rank non-overlap neighbours by CSLS-adjusted score.
        let mut ranked: Vec<Vec<(f64, usize)>> = vec![Vec::new(); notes.len()];
        for c in &cands {
            if !c.is_overlap {
                let adj = 2.0 * c.pair_sim - rstat[c.u] - rstat[c.v];
                ranked[c.u].push((adj, c.v));
                ranked[c.v].push((adj, c.u));
            }
        }
        let mut rank_of: Vec<HashMap<usize, usize>> = vec![HashMap::new(); notes.len()];
        for (ni, list) in ranked.iter_mut().enumerate() {
            list.sort_by(|x, y| {
                y.0.partial_cmp(&x.0)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| x.1.cmp(&y.1))
            });
            for (pos, &(_, other)) in list.iter().enumerate() {
                rank_of[ni].insert(other, pos);
            }
        }

        struct SemDraft {
            u: usize,
            v: usize,
            kind: &'static str,
            confidence: f64,
            weight: f64,
            ci: usize,
            cj: usize,
        }
        let mut drafts: Vec<SemDraft> = Vec::new();
        let sem_debug = std::env::var_os("MEMOR_SEM_DEBUG").is_some();
        for c in &cands {
            if explicit.contains(&(c.u, c.v)) {
                continue;
            }
            if c.is_overlap {
                drafts.push(SemDraft {
                    u: c.u,
                    v: c.v,
                    kind: "overlap",
                    confidence: 0.92,
                    weight: c.best_raw,
                    ci: c.best_ci,
                    cj: c.best_cj,
                });
                continue;
            }
            let adj = 2.0 * c.pair_sim - rstat[c.u] - rstat[c.v];
            let ru = rank_of[c.u].get(&c.v).copied().unwrap_or(usize::MAX);
            let rv = rank_of[c.v].get(&c.u).copied().unwrap_or(usize::MAX);
            if sem_debug && c.pair_sim >= 0.40 {
                eprintln!(
                    "semcand {} <-> {} pair={:.3} adj={:.3} ru={} rv={} overlap={}",
                    notes[c.u].1, notes[c.v].1, c.pair_sim, adj, ru, rv, c.is_overlap
                );
            }
            // Baseline gates (d2236cb calibration). Relaxing these was
            // trialled 2026-12-12 on a vault copy: recall gains came with a
            // vault-wide FP flood (66 -> 125-171 edges, community purity
            // 0.87 -> 0.79), so the strict gates stand. See audit note.
            let mutual = ru < 5 && rv < 5 && (!real_embed || (adj > 0.052 && c.pair_sim >= 0.60));
            let recip_weak = ((ru < 3 && rv < 7) || (rv < 3 && ru < 7))
                && (!real_embed || (adj > 0.040 && c.pair_sim >= 0.58));
            if mutual {
                drafts.push(SemDraft {
                    u: c.u,
                    v: c.v,
                    kind: "strong",
                    confidence: 0.82,
                    weight: c.pair_sim,
                    ci: c.best_ci,
                    cj: c.best_cj,
                });
            } else if recip_weak {
                drafts.push(SemDraft {
                    u: c.u,
                    v: c.v,
                    kind: "weak",
                    confidence: 0.52,
                    weight: c.pair_sim,
                    ci: c.best_ci,
                    cj: c.best_cj,
                });
            }
        }
        drafts.sort_by_key(|d| (d.u, d.v));

        let method = format!("semantic-knn:{model}");
        let tx = self.write_tx()?;
        tx.execute(
            "DELETE FROM edge_evidence WHERE edge_id IN (SELECT id FROM edges WHERE layer = 'semantic')",
            [],
        )?;
        tx.execute("DELETE FROM edges WHERE layer = 'semantic'", [])?;
        let mut written = 0usize;
        for d in &drafts {
            let (a_id, a_path, a_rev) = &notes[d.u];
            let (b_id, b_path, b_rev) = &notes[d.v];
            tx.execute(
                "INSERT INTO edges (src_note, dst_note, src_path, dst_path, layer, kind, weight, confidence, method, src_rev, dst_rev, status) \
                 VALUES (?1, ?2, ?3, ?4, 'semantic', ?5, ?6, ?7, ?8, ?9, ?10, 'derived')",
                params![
                    a_id,
                    b_id,
                    a_path,
                    b_path,
                    d.kind,
                    d.weight,
                    d.confidence,
                    method,
                    a_rev,
                    b_rev
                ],
            )?;
            let edge_id = tx.last_insert_rowid();
            let (x, y) = if cvs[d.ci].note_idx == d.u {
                (d.ci, d.cj)
            } else {
                (d.cj, d.ci)
            };
            tx.execute(
                "INSERT INTO edge_evidence (edge_id, chunk_id, start_line, end_line) VALUES (?1, ?2, ?3, ?4)",
                params![edge_id, cvs[x].chunk_id, cvs[x].start, cvs[x].end],
            )?;
            tx.execute(
                "INSERT INTO edge_evidence (edge_id, chunk_id, start_line, end_line) VALUES (?1, ?2, ?3, ?4)",
                params![edge_id, cvs[y].chunk_id, cvs[y].start, cvs[y].end],
            )?;
            written += 1;
        }
        tx.commit()?;
        self.set_meta("semantic_built_at", &Utc::now().to_rfc3339())?;
        self.set_meta("semantic_dirty", "0")?;
        Ok(written)
    }

    /// Recompute community partitions from the weighted union of edge layers.
    /// Explicit weighs most, lexical next, semantic by confidence. Keeps three
    /// resolutions and reuses stable community ids when a new partition
    /// overlaps the previous one by member overlap.
    pub fn build_communities(&mut self) -> Result<usize> {
        let notes: Vec<(String, String, String)> = self
            .conn
            .prepare("SELECT id, path, title FROM notes WHERE deleted = 0 ORDER BY path")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let index: HashMap<String, usize> = notes
            .iter()
            .enumerate()
            .map(|(i, (id, _, _))| (id.clone(), i))
            .collect();
        let ids: Vec<String> = notes.iter().map(|(id, _, _)| id.clone()).collect();
        let titles: Vec<String> = notes.iter().map(|(_, _, t)| t.clone()).collect();

        let rows: Vec<(String, String, String, String, f64, f64)> = self
            .conn
            .prepare(
                "SELECT src_note, dst_note, layer, kind, weight, confidence FROM edges \
                 WHERE dst_note NOT LIKE 'ghost:%' AND status != 'rejected'",
            )?
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut pair_w: HashMap<(usize, usize), f64> = HashMap::new();
        for (a, b, layer, kind, _weight, _confidence) in rows {
            let (Some(&ia), Some(&ib)) = (index.get(&a), index.get(&b)) else {
                continue;
            };
            if ia == ib {
                continue;
            }
            let w = match layer.as_str() {
                "explicit" => 3.0,
                "lexical" => 1.0,
                "semantic" => match kind.as_str() {
                    "overlap" => 1.5,
                    "weak" => 0.25,
                    _ => 0.5,
                },
                _ => 0.1,
            };
            let key = if ia < ib { (ia, ib) } else { (ib, ia) };
            *pair_w.entry(key).or_insert(0.0) += w;
        }
        let mut edges: Vec<(usize, usize, f64)> =
            pair_w.into_iter().map(|((a, b), w)| (a, b, w)).collect();
        edges.sort_by_key(|x| (x.0, x.1));

        let mut degree = vec![0f64; notes.len()];
        for &(a, b, w) in &edges {
            degree[a] += w;
            degree[b] += w;
        }

        // Previous partitions, for stable ids across rebuilds.
        let mut prev: HashMap<String, Vec<(String, HashSet<String>)>> = HashMap::new();
        {
            let mut stmt = self.conn.prepare("SELECT id, partition FROM communities")?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            for (cid, part) in rows {
                let members: HashSet<String> = self
                    .conn
                    .prepare("SELECT note_id FROM community_members WHERE community_id = ?1")?
                    .query_map(params![cid], |r| r.get(0))?
                    .collect::<std::result::Result<_, _>>()?;
                prev.entry(part).or_default().push((cid, members));
            }
        }

        // Distinguishing-term labels: title tokens, TF/IDF against the whole vault.
        let stop = [
            "the", "and", "for", "with", "from", "that", "this", "note", "notes", "into", "over",
            "your", "our",
        ];
        let tokens: Vec<Vec<String>> = titles
            .iter()
            .map(|t| {
                t.split(|c: char| !c.is_alphanumeric())
                    .filter(|w| w.len() >= 3)
                    .map(|w| w.to_ascii_lowercase())
                    .filter(|w| !stop.contains(&w.as_str()))
                    .collect()
            })
            .collect();
        let mut global: HashMap<String, usize> = HashMap::new();
        for ts in &tokens {
            for t in ts {
                *global.entry(t.clone()).or_insert(0) += 1;
            }
        }

        struct Row {
            id: String,
            partition: String,
            resolution: f64,
            label: String,
            members: Vec<String>,
        }
        let resolutions: [(f64, &str); 3] = [(0.5, "res0.5"), (1.0, "res1.0"), (1.5, "res1.5")];
        let mut out: Vec<Row> = Vec::new();
        for (res, partition) in resolutions {
            let result = rune_leiden::Leiden::new()
                .resolution(res)
                .random_seed(42)
                .fit(notes.len(), &edges);
            let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
            for (i, c) in result.communities.iter().enumerate() {
                groups.entry(*c).or_default().push(i);
            }
            let mut ordered: Vec<Vec<usize>> = groups.into_values().collect();
            ordered.sort_by_key(|g| g.iter().map(|&i| ids[i].clone()).min().unwrap_or_default());
            let mut used: HashSet<String> = HashSet::new();
            for group in ordered {
                let member_ids: Vec<String> = group.iter().map(|&i| ids[i].clone()).collect();
                let member_set: HashSet<String> = member_ids.iter().cloned().collect();
                let cid = match prev.get(partition) {
                    Some(list) => {
                        let mut best: Option<(&String, f64)> = None;
                        for (pid, pset) in list {
                            let inter = member_set.intersection(pset).count();
                            let ratio =
                                inter as f64 / member_set.len().max(pset.len()).max(1) as f64;
                            if ratio >= 0.5
                                && best.as_ref().map(|(_, r)| ratio > *r).unwrap_or(true)
                            {
                                best = Some((pid, ratio));
                            }
                        }
                        match best {
                            Some((pid, _)) if !used.contains(pid) => pid.clone(),
                            _ => {
                                let id = format!("{partition}-{:016x}", member_hash(&member_ids));
                                if used.contains(&id) {
                                    format!("{id}-{}", used.len())
                                } else {
                                    id
                                }
                            }
                        }
                    }
                    None => format!("{partition}-{:016x}", member_hash(&member_ids)),
                };
                used.insert(cid.clone());
                let central = group
                    .iter()
                    .copied()
                    .max_by(|&a, &b| {
                        degree[a]
                            .partial_cmp(&degree[b])
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .unwrap_or(group[0]);
                let central_title = if titles[central].is_empty() {
                    notes[central].1.clone()
                } else {
                    titles[central].clone()
                };
                let mut local: HashMap<String, usize> = HashMap::new();
                for &i in &group {
                    for t in &tokens[i] {
                        *local.entry(t.clone()).or_insert(0) += 1;
                    }
                }
                let term = local
                    .iter()
                    .filter(|(_, c)| **c >= 2)
                    .max_by(|a, b| {
                        let ra = *a.1 as f64 / global.get(a.0).copied().unwrap_or(1) as f64;
                        let rb = *b.1 as f64 / global.get(b.0).copied().unwrap_or(1) as f64;
                        ra.partial_cmp(&rb)
                            .unwrap_or(std::cmp::Ordering::Equal)
                            .then_with(|| a.0.cmp(b.0))
                    })
                    .map(|(t, _)| t.clone());
                let label = match term {
                    Some(t) => format!("{t} \u{00b7} {central_title}"),
                    None => central_title,
                };
                out.push(Row {
                    id: cid,
                    partition: partition.to_string(),
                    resolution: res,
                    label,
                    members: member_ids,
                });
            }
        }

        let tx = self.write_tx()?;
        tx.execute("DELETE FROM community_members", [])?;
        tx.execute("DELETE FROM communities", [])?;
        for row in &out {
            tx.execute(
                "INSERT INTO communities (id, partition, resolution, label, size) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    row.id,
                    row.partition,
                    row.resolution,
                    row.label,
                    row.members.len() as i64
                ],
            )?;
            for m in &row.members {
                tx.execute(
                    "INSERT OR IGNORE INTO community_members (community_id, note_id) VALUES (?1, ?2)",
                    params![row.id, m],
                )?;
            }
        }
        tx.commit()?;
        Ok(out.len())
    }

    /// Map note id -> (community id at res1.0, community label).
    pub fn note_communities(&self) -> Result<HashMap<String, (String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT m.note_id, c.id, c.label FROM community_members m \
             JOIN communities c ON c.id = m.community_id WHERE c.partition = 'res1.0'",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let (note_id, community, label) = row?;
            out.insert(note_id, (community, label));
        }
        Ok(out)
    }

    /// Number of stored community rows (for `graph status`).
    pub fn community_count(&self) -> Result<usize> {
        Ok(self
            .conn
            .query_row("SELECT COUNT(*) FROM communities", [], |r| {
                r.get::<_, i64>(0)
            })? as usize)
    }

    fn link_decisions_path(&self) -> std::path::PathBuf {
        self.vault_root.join(".memor").join("link-decisions.jsonl")
    }

    /// Read the append-only rejected-link decisions (D7). Malformed lines are
    /// skipped with a warning so one bad line cannot block the layer.
    pub fn read_link_decisions(&self) -> Result<Vec<LinkDecision>> {
        let path = self.link_decisions_path();
        if !path.exists() {
            return Ok(Vec::new());
        }
        let text =
            std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        let mut out = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            match serde_json::from_str::<LinkDecision>(line) {
                Ok(d) => out.push(d),
                Err(e) => tracing::warn!("skip malformed link decision: {e}"),
            }
        }
        Ok(out)
    }

    fn pair_decided(decisions: &[LinkDecision], from: &str, to: &str) -> bool {
        decisions
            .iter()
            .any(|d| (d.from == from && d.to == to) || (d.from == to && d.to == from))
    }

    fn link_exists(&self, from: &str, to: &str) -> Result<bool> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM links l JOIN notes s ON s.id = l.src_note \
             WHERE s.path = ?1 AND l.dest_path = ?2 AND s.deleted = 0",
            params![from, to],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    /// Validate a proposed link without writing anything. Proposals are not
    /// persisted: the caller must pass the reason to `accept_link`/`reject_link`.
    pub fn propose_link(&self, from: &str, to: &str, reason: &str) -> Result<LinkProposal> {
        check_rel(from)?;
        check_rel(to)?;
        if from == to {
            bail!("cannot link a note to itself: {from}");
        }
        let reason = reason.split_whitespace().collect::<Vec<_>>().join(" ");
        if reason.is_empty() {
            bail!("reason is required");
        }
        if self.read_note_by_path(from)?.is_none() {
            bail!("note not found: {from}");
        }
        if self.read_note_by_path(to)?.is_none() {
            bail!("note not found: {to}");
        }
        let decisions = self.read_link_decisions()?;
        let rejected = Self::pair_decided(&decisions, from, to);
        let already_linked = self.link_exists(from, to)? || self.link_exists(to, from)?;
        let mut evidence = Vec::new();
        let mut stmt = self.conn.prepare(
            "SELECT layer, kind FROM edges \
             WHERE ((src_path = ?1 AND dst_path = ?2) OR (src_path = ?2 AND dst_path = ?1)) \
             AND status != 'rejected'",
        )?;
        let rows = stmt.query_map(params![from, to], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (layer, kind) = row?;
            evidence.push(format!("{layer}:{kind}"));
        }
        evidence.sort();
        evidence.dedup();
        Ok(LinkProposal {
            from: from.to_string(),
            to: to.to_string(),
            reason,
            already_linked,
            rejected,
            evidence,
        })
    }

    fn mark_rejected_edges(&self, from: &str, to: &str) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE edges SET status = 'rejected' WHERE layer != 'explicit' \
             AND ((src_path = ?1 AND dst_path = ?2) OR (src_path = ?2 AND dst_path = ?1))",
            params![from, to],
        )?)
    }

    /// Append a rejection to `.memor/link-decisions.jsonl` and mark matching
    /// non-explicit edges rejected. Duplicate rejections are not appended.
    pub fn reject_link(&self, from: &str, to: &str, reason: &str) -> Result<LinkDecision> {
        check_rel(from)?;
        check_rel(to)?;
        if from == to {
            bail!("cannot reject a self link: {from}");
        }
        let reason = reason.split_whitespace().collect::<Vec<_>>().join(" ");
        if reason.is_empty() {
            bail!("reason is required");
        }
        let existing = self.read_link_decisions()?;
        if let Some(d) = existing
            .iter()
            .find(|d| (d.from == from && d.to == to) || (d.from == to && d.to == from))
        {
            self.mark_rejected_edges(from, to)?;
            return Ok(d.clone());
        }
        let decision = LinkDecision {
            from: from.to_string(),
            to: to.to_string(),
            reason,
            at: Utc::now().to_rfc3339(),
        };
        let path = self.link_decisions_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("open {}", path.display()))?;
        writeln!(file, "{}", serde_json::to_string(&decision)?)?;
        self.mark_rejected_edges(from, to)?;
        self.apply_link_decisions()?;
        self.bump_graph_version()?;
        Ok(decision)
    }

    /// Re-apply the decisions sidecar after a rebuild (D7). Explicit links in
    /// notes always win; only derived lexical/semantic edges are suppressed.
    pub fn apply_link_decisions(&self) -> Result<usize> {
        let decisions = self.read_link_decisions()?;
        let mut changed = 0;
        for d in &decisions {
            changed += self.mark_rejected_edges(&d.from, &d.to)?;
        }
        Ok(changed)
    }

    /// Accept a proposed link by appending to the note's managed `## Related`
    /// section through the CAS update path. Rejection history is overridden by
    /// an explicit human accept.
    pub fn accept_link(
        &mut self,
        from: &str,
        to: &str,
        reason: &str,
        expected: &str,
    ) -> Result<Note> {
        check_rel(from)?;
        check_rel(to)?;
        if from == to {
            bail!("cannot link a note to itself: {from}");
        }
        let reason = reason.split_whitespace().collect::<Vec<_>>().join(" ");
        if reason.is_empty() {
            bail!("reason is required");
        }
        let current = self.read_note_text(from)?;
        let Some(next) = crate::markdown::append_related(&current, to, &reason) else {
            return self
                .read_note_by_path(from)?
                .map(|(note, _)| note)
                .ok_or_else(|| anyhow!("note not found: {from}"));
        };
        let note = self.update_note(from, &next, expected, Some("accept related link"))?;
        self.rebuild_graph_edges()?;
        self.apply_link_decisions()?;
        self.build_communities()?;
        Ok(note)
    }

    /// Janitor merge/dedupe proposal (read-only): title twins + byte-identical
    /// chunk groups across live notes. Never merges — the agent/human decides
    /// (supersede, move, or delete). Bounded by `limit` per kind.
    pub fn duplicate_clusters(&self, limit: usize) -> Result<Vec<DuplicateCluster>> {
        let mut out = Vec::new();
        // Same title, different paths.
        let mut stmt = self.conn.prepare(
            "SELECT title, GROUP_CONCAT(path, char(9)) FROM notes WHERE deleted = 0 GROUP BY title HAVING COUNT(*) > 1 ORDER BY COUNT(*) DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit.min(100) as i64], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (title, paths_raw) = row?;
            let mut paths: Vec<String> = paths_raw.split('\t').map(|s| s.to_string()).collect();
            paths.sort();
            paths.dedup();
            if paths.len() >= 2 {
                out.push(DuplicateCluster {
                    kind: "title".to_string(),
                    key: title,
                    count: paths.len(),
                    paths,
                });
            }
        }
        // Byte-identical chunk text in 2+ live notes (nontrivial chunks only).
        // (GROUP_CONCAT without DISTINCT: SQLite forbids DISTINCT with a
        // custom separator; paths dedup in Rust below.)
        let mut stmt = self.conn.prepare(
            "SELECT c.text, GROUP_CONCAT(n.path, char(9)) FROM chunks c JOIN notes n ON n.id = c.note_id WHERE n.deleted = 0 AND LENGTH(c.text) >= 40 GROUP BY c.text HAVING COUNT(DISTINCT c.note_id) > 1 ORDER BY COUNT(DISTINCT c.note_id) DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit.min(100) as i64], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (text, paths_raw) = row?;
            let mut paths: Vec<String> = paths_raw.split('\t').map(|s| s.to_string()).collect();
            paths.sort();
            paths.dedup();
            if paths.len() >= 2 {
                let key: String = text.chars().take(120).collect();
                out.push(DuplicateCluster {
                    kind: "identical-text".to_string(),
                    key,
                    count: paths.len(),
                    paths,
                });
            }
        }
        Ok(out)
    }

    /// Operation history (newest first), optionally filtered by op name.
    /// This is the read surface for the audit records required by §10.
    pub fn audit_log(&self, limit: usize, op: Option<&str>) -> Result<Vec<AuditEntry>> {
        self.audit_log_filtered(limit, op, None, None)
    }

    /// Audit entries newest first with optional delta cursors.
    ///
    /// `since` is a normalized UTC RFC3339 cursor (see [`normalize_since`]);
    /// entries are matched when `created_at > since`. `after_id` is the exact
    /// monotonic cursor (`id > after_id`). Both filters combine with AND, as
    /// does `op`. Save the newest `id` (or timestamp) in a checkpoint note to
    /// resume with only the changes since the last session (token audit
    /// 2026-12-30).
    pub fn audit_log_filtered(
        &self,
        limit: usize,
        op: Option<&str>,
        since: Option<&str>,
        after_id: Option<i64>,
    ) -> Result<Vec<AuditEntry>> {
        let row = |r: &rusqlite::Row| -> rusqlite::Result<AuditEntry> {
            Ok(AuditEntry {
                id: r.get(0)?,
                created_at: r.get(1)?,
                op: r.get(2)?,
                note_id: r.get(3)?,
                detail: r.get(4)?,
            })
        };
        let mut clauses: Vec<&str> = Vec::new();
        let mut args: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(op) = op {
            clauses.push("op = ?");
            args.push(rusqlite::types::Value::Text(op.to_string()));
        }
        if let Some(since) = since {
            clauses.push("created_at > ?");
            args.push(rusqlite::types::Value::Text(since.to_string()));
        }
        if let Some(after_id) = after_id {
            clauses.push("id > ?");
            args.push(rusqlite::types::Value::Integer(after_id));
        }
        let mut sql = String::from("SELECT id, created_at, op, note_id, detail FROM audit");
        if !clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&clauses.join(" AND "));
        }
        sql.push_str(" ORDER BY id DESC LIMIT ?");
        args.push(rusqlite::types::Value::Integer(limit as i64));
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(args.iter()), row)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .context("audit log")
    }

    /// Deleted notes with tombstones (newest first) so restores are
    /// discoverable without knowing the exact path.
    pub fn list_deleted(&self, limit: usize) -> Result<Vec<DeletedNote>> {
        let mut stmt = self.conn.prepare(
            "SELECT note_id, previous_path, deleted_at, reason FROM tombstones ORDER BY deleted_at DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |r| {
            Ok(DeletedNote {
                note_id: r.get(0)?,
                path: r.get(1)?,
                deleted_at: r.get(2)?,
                reason: r.get(3)?,
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .context("deleted notes")
    }

    // ---------------- vector search (embed feature) ----------------

    /// Number of chunks with stored vectors (0 when never embedded).
    pub fn vec_count(&self) -> Result<usize> {
        #[cfg(not(feature = "embed"))]
        {
            Ok(0)
        }
        #[cfg(feature = "embed")]
        {
            if !self.vec_tables_exist()? {
                return Ok(0);
            }
            let n: i64 = self
                .conn
                .query_row("SELECT COUNT(*) FROM vec_map", [], |r| r.get(0))?;
            Ok(n as usize)
        }
    }

    #[cfg(feature = "embed")]
    fn vec_tables_exist(&self) -> Result<bool> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('vec_chunks','vec_map')",
            [],
            |r| r.get(0),
        )?;
        Ok(n == 2)
    }

    #[cfg(feature = "embed")]
    fn ensure_vec_tables(&self) -> Result<()> {
        self.conn.execute_batch(
            "CREATE VIRTUAL TABLE IF NOT EXISTS vec_chunks USING vec0(embedding float[384]);
             CREATE TABLE IF NOT EXISTS vec_map (chunk_id TEXT PRIMARY KEY, rowid INTEGER NOT NULL);",
        )?;
        Ok(())
    }

    fn get_meta(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| {
                r.get(0)
            })
            .ok())
    }

    fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Embed all chunks missing vectors (batched). Enforces a single
    /// embedding model: a model/dims change clears stale vectors first.
    /// Returns the number of chunks embedded.
    #[cfg(feature = "embed")]
    pub fn embed_pending(
        &mut self,
        provider: &mut dyn crate::embed::EmbeddingProvider,
        limit: usize,
    ) -> Result<usize> {
        use zerocopy::IntoBytes;
        self.ensure_vec_tables()?;
        if provider.dims() != 384 {
            bail!(
                "embedding dims {} != 384; v1 vector storage is fixed to BGE-small",
                provider.dims()
            );
        }
        let model = provider.model_id().to_string();
        if self.get_meta("embedding_model")?.as_deref() != Some(model.as_str())
            || self.get_meta("embedding_dims")?.as_deref() != Some("384")
        {
            self.conn
                .execute_batch("DELETE FROM vec_chunks; DELETE FROM vec_map;")?;
            self.set_meta("embedding_model", &model)?;
            self.set_meta("embedding_dims", "384")?;
        }
        let mut stmt = self.conn.prepare(
            "SELECT c.id, c.text FROM chunks c LEFT JOIN vec_map m ON m.chunk_id = c.id WHERE m.rowid IS NULL LIMIT ?1",
        )?;
        let pending: Vec<(String, String)> = stmt
            .query_map(params![limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        drop(stmt);
        let mut done = 0;
        for batch in pending.chunks(32) {
            let texts: Vec<&str> = batch.iter().map(|(_, t)| t.as_str()).collect();
            let vecs = provider.embed(&texts)?;
            for ((chunk_id, _), v) in batch.iter().zip(vecs.iter()) {
                if v.len() != 384 {
                    bail!(
                        "embedding for {chunk_id} has dims {}, expected 384",
                        v.len()
                    );
                }
                let bytes = v.as_slice().as_bytes().to_vec();
                self.conn.execute(
                    "INSERT INTO vec_chunks(embedding) VALUES (?1)",
                    params![bytes],
                )?;
                let rowid = self.conn.last_insert_rowid();
                self.conn.execute(
                    "INSERT OR REPLACE INTO vec_map(chunk_id, rowid) VALUES (?1, ?2)",
                    params![chunk_id, rowid],
                )?;
                done += 1;
            }
        }
        if done > 0 {
            self.set_meta("semantic_dirty", "1")?;
        }
        Ok(done)
    }

    /// Process pending embeddings, then refresh semantic edges + communities.
    /// Does not scan or build status; callers do that around it. Sets
    /// `last_intake_at` only when every live chunk is embedded.
    #[cfg(feature = "embed")]
    pub fn process_pending(
        &mut self,
        provider: &mut dyn crate::embed::EmbeddingProvider,
        budget: Option<usize>,
        time_budget: Option<std::time::Duration>,
        lease_owner: Option<&str>,
    ) -> Result<ProcessReport> {
        let started = std::time::Instant::now();
        let pending_before = self.vec_pending_count()?;
        let mut embedded = 0usize;
        let mut lease_lost = false;
        loop {
            if let Some(owner) = lease_owner {
                if !self.refresh_intake_lease(owner)? {
                    lease_lost = true;
                    break;
                }
            }
            if budget.is_some_and(|b| embedded >= b) {
                break;
            }
            if time_budget.is_some_and(|t| started.elapsed() >= t) {
                break;
            }
            let remaining = budget
                .map(|b| b.saturating_sub(embedded))
                .unwrap_or(usize::MAX);
            // Small outer batch keeps time-budget checks and lease heartbeats
            // frequent so other sessions see progress and interrupts stay cheap.
            let n = self.embed_pending(provider, 32.min(remaining))?;
            if n == 0 {
                break;
            }
            embedded += n;
        }
        let pending_after = self.vec_pending_count()?;
        let completed = pending_after == 0 && !lease_lost;
        let mut semantic_edges = 0usize;
        let mut communities = self.community_count()?;
        if completed {
            semantic_edges = self.rebuild_semantic_edges()?;
            communities = self.build_communities()?;
            self.bump_graph_version()?;
            self.set_meta("last_intake_at", &Utc::now().to_rfc3339())?;
        }
        let time_limited = time_budget.is_some_and(|t| started.elapsed() >= t);
        let stop_reason = if completed {
            None
        } else if lease_lost {
            Some(format!(
                "intake lease lost to another worker with {pending_after} chunk(s) pending (of {pending_before})"
            ))
        } else if time_limited {
            Some(format!(
                "time budget reached with {pending_after} chunk(s) pending (of {pending_before})"
            ))
        } else if budget.is_some_and(|b| embedded >= b) {
            Some(format!(
                "chunk budget reached with {pending_after} chunk(s) pending (of {pending_before})"
            ))
        } else {
            Some(format!(
                "embed stalled with {pending_after} chunk(s) pending (of {pending_before})"
            ))
        };
        Ok(ProcessReport {
            completed,
            stop_reason,
            embedded_chunks: embedded,
            pending_before,
            pending_after,
            semantic_edges,
            communities,
        })
    }

    /// Bounded intake: scan -> embed within limits -> finalize semantic layer
    /// only when every pending chunk is embedded. Safe to call again to resume.
    #[cfg(feature = "embed")]
    pub fn intake_bounded(
        &mut self,
        provider: &mut dyn crate::embed::EmbeddingProvider,
        max_chunks: Option<usize>,
        time_budget: Option<std::time::Duration>,
        lease_owner: Option<&str>,
    ) -> Result<IntakeReport> {
        let scan = self.scan_with_excludes(&[], false)?;
        let processed = self.process_pending(provider, max_chunks, time_budget, lease_owner)?;
        let mut status = self.status()?;
        // This caller owns the lease while running; report itself as not
        // "another worker in progress" so the returned freshness is actionable.
        if lease_owner.is_some() && status.freshness.intake_in_progress {
            status.freshness = Freshness::from_parts(
                status.chunks_embedded,
                status.freshness.chunks_total,
                status.semantic_stale,
                status.semantic_built_at.clone(),
                status.last_intake_at.clone(),
                false,
            );
            status.summary.next_action = status.freshness.next_action.clone();
        }
        let orphan_total = status.orphan_total;
        let orphan_states = status.orphan_states.clone();
        let next_action = if processed.completed {
            None
        } else {
            Some(
                "Call memor_intake_vault again to continue from the saved progress; do not run concurrent intakes"
                    .to_string(),
            )
        };
        Ok(IntakeReport {
            completed: processed.completed,
            stop_reason: processed.stop_reason,
            changed_notes: scan.changed,
            embedded_chunks: processed.embedded_chunks,
            pending_before: processed.pending_before,
            pending_after: processed.pending_after,
            next_action,
            semantic_edges: processed.semantic_edges,
            communities: processed.communities,
            notes: status.notes,
            chunks: status.chunks,
            orphan_total,
            orphan_states,
            status,
        })
    }

    /// One-pass intake: scan -> embed all pending chunks -> rebuild semantic
    /// edges + communities -> report health. Idempotent; reports the stage it
    /// stopped at instead of claiming success with pending vectors.
    #[cfg(feature = "embed")]
    pub fn intake(
        &mut self,
        provider: &mut dyn crate::embed::EmbeddingProvider,
    ) -> Result<IntakeReport> {
        self.intake_bounded(provider, None, None, None)
    }

    /// Scan-only fallback for builds without the `embed` feature. Always
    /// reports `completed: false` with the stage that could not run.
    #[cfg(not(feature = "embed"))]
    pub fn intake(&mut self) -> Result<IntakeReport> {
        let scan = self.scan_with_excludes(&[], false)?;
        let communities = self.community_count()?;
        let status = self.status()?;
        let orphan_total = status.orphan_total;
        let orphan_states = status.orphan_states.clone();
        Ok(IntakeReport {
            completed: false,
            stop_reason: Some(
                "embed support not compiled in; rebuild with --features embed".to_string(),
            ),
            changed_notes: scan.changed,
            embedded_chunks: 0,
            pending_before: status.chunks_pending,
            pending_after: status.chunks_pending,
            next_action: Some(
                "Rebuild with --features embed and run memor_intake_vault / `memor intake`"
                    .to_string(),
            ),
            semantic_edges: 0,
            communities,
            notes: status.notes,
            chunks: status.chunks,
            orphan_total,
            orphan_states,
            status,
        })
    }

    /// Embed all chunks missing vectors, looping in `batch`-sized passes until
    /// none are pending (or `budget`, when `Some`, is consumed).
    ///
    /// Stops early if a pass embeds zero chunks while chunks are still
    /// pending (no infinite loop on a stuck provider). Returns total embedded.
    #[cfg(feature = "embed")]
    pub fn embed_all(
        &mut self,
        provider: &mut dyn crate::embed::EmbeddingProvider,
        batch: usize,
        budget: Option<usize>,
    ) -> Result<usize> {
        let mut done = 0;
        loop {
            let remaining = budget.map(|b| b.saturating_sub(done)).unwrap_or(usize::MAX);
            if remaining == 0 {
                break;
            }
            let n = self.embed_pending(provider, batch.min(remaining))?;
            if n == 0 {
                break;
            }
            done += n;
        }
        Ok(done)
    }

    /// Number of chunks still missing vectors (0 when fully embedded).
    #[cfg(feature = "embed")]
    pub fn vec_pending_count(&self) -> Result<usize> {
        if !self.vec_tables_exist()? {
            let n: i64 = self
                .conn
                .query_row("SELECT COUNT(*) FROM chunks", [], |r| r.get(0))?;
            return Ok(n as usize);
        }
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM chunks c LEFT JOIN vec_map m ON m.chunk_id = c.id WHERE m.rowid IS NULL",
            [],
            |r| r.get(0),
        )?;
        Ok(n as usize)
    }

    /// Vector similarity search returning citation-ready hits (method "vector").
    #[cfg(feature = "embed")]
    pub fn vector_search_hits(
        &self,
        query_vec: &[f32],
        limit: usize,
    ) -> Result<Vec<crate::retrieval::Hit>> {
        use zerocopy::IntoBytes;
        if !self.vec_tables_exist()? || self.vec_count()? == 0 {
            return Ok(vec![]);
        }
        let qbytes = query_vec.as_bytes().to_vec();
        let mut stmt = self.conn.prepare(
            "SELECT rowid, distance FROM vec_chunks WHERE embedding MATCH ?1 ORDER BY distance LIMIT ?2",
        )?;
        let rows: Vec<(i64, f64)> = stmt
            .query_map(params![qbytes, limit as i64], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let mut hits = Vec::new();
        for (rowid, distance) in rows {
            #[allow(clippy::type_complexity)]
            let row: Option<(
                String,
                String,
                String,
                String,
                String,
                u32,
                u32,
                String,
                String,
                String,
                String,
                Option<String>,
            )> = self
                .conn
                .query_row(
                    "SELECT c.id, c.note_id, n.path, n.title, c.heading_path, c.start_line, c.end_line, c.text, n.content_hash, n.revision_id, n.updated_at, n.superseded_by
                     FROM vec_map m JOIN chunks c ON c.id = m.chunk_id JOIN notes n ON n.id = c.note_id
                     WHERE m.rowid = ?1 AND n.deleted = 0",
                    params![rowid],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                            r.get(7)?,
                            r.get(8)?,
                            r.get(9)?,
                            r.get(10)?,
                            r.get(11)?,
                        ))
                    },
                )
                .ok();
            if let Some((
                chunk_id,
                note_id,
                path,
                title,
                heading_json,
                start_line,
                end_line,
                text,
                content_hash,
                revision_id,
                updated_at,
                superseded,
            )) = row
            {
                let backlink_count: usize = self
                    .conn
                    .query_row(
                        "SELECT COUNT(*) FROM links l JOIN notes s ON s.id = l.src_note WHERE l.dest_path = ?1 AND s.deleted = 0",
                        params![path],
                        |rr| rr.get::<_, i64>(0),
                    )
                    .unwrap_or(0) as usize;
                let is_stale = superseded.is_some();
                hits.push(crate::retrieval::Hit {
                    note_id,
                    path,
                    title,
                    heading_path: serde_json::from_str(&heading_json).unwrap_or_default(),
                    start_line,
                    end_line,
                    chunk_id,
                    method: "vector".to_string(),
                    score: -distance,
                    snippet: crate::retrieval::bound_snippet(&text, 800),
                    content_hash,
                    revision_id,
                    sources: vec!["vector".to_string()],
                    also_in: Vec::new(),
                    more_in_note: 0,
                    updated_at,
                    backlink_count,
                    superseded_by: superseded,
                    is_stale,
                    conflict_hint: None,
                });
            }
        }
        Ok(hits)
    }

    #[cfg(feature = "embed")]
    fn remove_note_vectors_tx(tx: &rusqlite::Transaction, note_id: &str) -> Result<()> {
        let n: i64 = tx.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('vec_chunks','vec_map')",
            [],
            |r| r.get(0),
        )?;
        if n != 2 {
            return Ok(());
        }
        tx.execute(
            "DELETE FROM vec_chunks WHERE rowid IN (SELECT m.rowid FROM vec_map m JOIN chunks c ON c.id = m.chunk_id WHERE c.note_id = ?1)",
            params![note_id],
        )?;
        tx.execute(
            "DELETE FROM vec_map WHERE chunk_id IN (SELECT id FROM chunks WHERE note_id = ?1)",
            params![note_id],
        )?;
        Ok(())
    }

    #[cfg(not(feature = "embed"))]
    fn remove_note_vectors_tx(_tx: &rusqlite::Transaction, _note_id: &str) -> Result<()> {
        Ok(())
    }

    // ---------------- internal helpers ----------------

    fn note_row(&self, rel: &str) -> Result<Option<NoteRow>> {
        let row: Option<NoteRow> = self
            .conn
            .query_row(
                "SELECT id, title, content_hash, revision_id FROM notes WHERE path = ?1 AND deleted = 0",
                params![rel],
                |r| {
                    Ok(NoteRow {
                        id: r.get(0)?,
                        title: r.get(1)?,
                        content_hash: r.get(2)?,
                        revision_id: r.get(3)?,
                    })
                },
            )
            .ok();
        Ok(row)
    }

    fn live_note(&self, id: &str) -> Result<Option<Note>> {
        let row: Option<NoteRowById> = self
            .conn
            .query_row(
                "SELECT id, path, title, content_hash, revision_id, updated_at, superseded_by,
                    (SELECT GROUP_CONCAT(tag, char(9)) FROM tags t WHERE t.note_id = notes.id),
                    (SELECT GROUP_CONCAT(alias, char(9)) FROM aliases a WHERE a.note_id = notes.id)
                 FROM notes WHERE id = ?1 AND deleted = 0",
                params![id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                        r.get(8)?,
                    ))
                },
            )
            .ok();
        let Some((id, path, title, hash, rev, updated, superseded, tags, aliases)) = row else {
            return Ok(None);
        };
        Ok(Some(Note {
            id: Uuid::parse_str(&id).unwrap_or_else(|_| Uuid::nil()),
            path,
            title,
            content_hash: hash,
            revision_id: Uuid::parse_str(&rev).unwrap_or_else(|_| Uuid::nil()),
            updated_at: updated.parse().unwrap_or_else(|_| Utc::now()),
            deleted: false,
            tags: split_list(tags),
            aliases: split_list(aliases),
            is_stale: superseded.is_some(),
            superseded_by: superseded,
        }))
    }

    /// Trash location as a vault-relative path, for capability-confined IO.
    fn trash_rel(&self, note_id: &Uuid) -> String {
        format!(".memor/trash/{note_id}.md")
    }

    /// True iff `rel` names an existing regular file, addressed through the
    /// vault capability handle. Symlinks, junctions, and other reparse points
    /// are refused outright: the index tracks regular files only.
    fn ensure_regular_file(&self, rel: &str) -> Result<bool> {
        match self.dir.symlink_metadata(rel) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
            Ok(md) => {
                if md.file_type().is_symlink() {
                    bail!("refusing to operate on symlink: {rel}");
                }
                Ok(true)
            }
        }
    }

    /// Require an absent path (creation, move/rename destination, restore target).
    fn require_absent(&self, rel: &str, what: &str) -> Result<()> {
        if self.ensure_regular_file(rel)? {
            bail!("{what} already exists: {rel} (refusing to overwrite)");
        }
        Ok(())
    }

    /// Require an existing regular file (update/delete/move source).
    fn require_regular(&self, rel: &str) -> Result<()> {
        if !self.ensure_regular_file(rel)? {
            bail!("note not found: {rel}");
        }
        Ok(())
    }

    /// Read note bytes through the capability handle (regular files only).
    fn read_note_bytes(&self, rel: &str) -> Result<Vec<u8>> {
        self.require_regular(rel)?;
        Ok(self.dir.read(rel)?)
    }

    /// Note text through the capability handle (lossy UTF-8, like before).
    pub fn read_note_text(&self, rel: &str) -> Result<String> {
        Ok(String::from_utf8_lossy(&self.read_note_bytes(rel)?).to_string())
    }

    /// Write note bytes through the capability handle (parent dirs created).
    /// Refuses symlinked destinations even when the caller already checked:
    /// `write` would otherwise follow a swapped-in link.
    fn write_note_bytes(&self, rel: &str, content: &[u8]) -> Result<()> {
        if let Ok(md) = self.dir.symlink_metadata(rel) {
            if md.file_type().is_symlink() {
                bail!("refusing to operate on symlink: {rel}");
            }
        }
        if let Some(parent) = std::path::Path::new(rel).parent() {
            if !parent.as_os_str().is_empty() {
                self.dir.create_dir_all(parent)?;
            }
        }
        Ok(self.dir.write(rel, content)?)
    }

    fn audit(&self, op: &str, note_id: &str, detail: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO audit (created_at, op, note_id, detail) VALUES (?1, ?2, ?3, ?4)",
            params![Utc::now().to_rfc3339(), op, note_id, detail],
        )?;
        Ok(())
    }

    /// Tombstone a file that vanished outside the app. Content is
    /// reassembled best-effort from indexed chunks into trash.
    fn external_delete(&mut self, note_id: &Uuid, rel: &str) -> Result<()> {
        let row: Option<(String, String)> = self
            .conn
            .query_row(
                "SELECT content_hash, revision_id FROM notes WHERE id = ?1",
                params![note_id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();
        let Some((hash, rev)) = row else {
            return Ok(());
        };
        let rebuilt = self
            .reconstruct_from_chunks(&note_id.to_string())
            .unwrap_or_default();
        self.dir.create_dir_all(".memor/trash")?;
        if !rebuilt.is_empty() {
            self.dir
                .write(self.trash_rel(note_id), rebuilt.as_bytes())?;
        }
        let now = Utc::now().to_rfc3339();
        let rev_id = Uuid::new_v4();
        let tx = self.write_tx()?;
        tx.execute(
            "UPDATE notes SET deleted=1, revision_id=?1, updated_at=?2 WHERE id=?3",
            params![rev_id.to_string(), now, note_id.to_string()],
        )?;
        tx.execute(
            "INSERT INTO revisions (id, note_id, content_hash, created_at, origin, message) VALUES (?1,?2,?3,?4,'deleted','externally deleted')",
            params![rev_id.to_string(), note_id.to_string(), hash, now],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO tombstones (note_id, previous_revision, previous_hash, previous_path, deleted_at, reason) VALUES (?1,?2,?3,?4,?5,'externally deleted; content reassembled best-effort from index')",
            params![note_id.to_string(), rev, hash, rel, now],
        )?;
        tx.commit()?;
        self.audit("external_delete", &note_id.to_string(), rel)?;
        Ok(())
    }

    fn reconstruct_from_chunks(&self, note_id: &str) -> Result<String> {
        let mut stmt = self
            .conn
            .prepare("SELECT text FROM chunks WHERE note_id = ?1 ORDER BY start_byte")?;
        let rows = stmt.query_map(params![note_id], |r| r.get::<_, String>(0))?;
        let mut out = String::new();
        for r in rows {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&r?);
        }
        Ok(out)
    }
}

#[derive(Debug, Clone)]
struct NoteRow {
    id: String,
    #[allow(dead_code)]
    title: String,
    content_hash: String,
    revision_id: String,
}

/// Full note row incl. superseded link + aggregated tags/aliases (by path lookup).
type NoteRowByPath = (
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// Full note row incl. superseded link + aggregated tags/aliases (by id lookup).
type NoteRowById = (
    String,
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// Returned (as an error) when an update/delete expected-revision check fails.
/// Nothing is written; the caller can re-read and retry with the current revision.
#[derive(Debug, Clone)]
pub struct Conflict {
    pub note_id: String,
    pub path: String,
    pub expected: String,
    pub actual_revision: String,
    pub actual_hash: String,
}

impl fmt::Display for Conflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "revision conflict for {}: expected '{}', but current revision is '{}' (sha256:{}). Re-read the note and retry.",
            self.path, self.expected, self.actual_revision, self.actual_hash
        )
    }
}

impl std::error::Error for Conflict {}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Backlink {
    pub path: String,
    pub title: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct EdgeEvidence {
    pub start_line: Option<u32>,
    pub end_line: Option<u32>,
}

/// One rejected-link decision, appended to `.memor/link-decisions.jsonl` (D7).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct LinkDecision {
    pub from: String,
    pub to: String,
    pub reason: String,
    pub at: String,
}

/// A validated link proposal. Nothing is written until `accept_link`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct LinkProposal {
    pub from: String,
    pub to: String,
    pub reason: String,
    pub already_linked: bool,
    pub rejected: bool,
    pub evidence: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct EdgeRecord {
    pub src_note: String,
    pub dst_note: String,
    pub src_path: String,
    pub dst_path: String,
    pub layer: String,
    pub kind: String,
    pub weight: f64,
    pub confidence: f64,
    pub method: String,
    pub src_rev: Option<String>,
    pub dst_rev: Option<String>,
    pub status: String,
    pub evidence: Vec<EdgeEvidence>,
}

/// FNV-1a over sorted member ids; deterministic seed for new community ids.
fn member_hash(sorted_ids: &[String]) -> u64 {
    let mut h: u64 = 1469598103934665603;
    for id in sorted_ids {
        for b in id.bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(1099511628211);
        }
        h ^= 0xff;
        h = h.wrapping_mul(1099511628211);
    }
    h
}

/// Normalize a leaf heading to a DF key: strip markdown markers/punctuation,
/// collapse whitespace, lowercase. `None` for empty/punctuation-only headings.
#[cfg(feature = "embed")]
fn clean_heading_key(raw: &str) -> Option<String> {
    let mut s = raw.trim().trim_start_matches('#').trim().to_string();
    while let Some(stripped) = s.strip_prefix(char::is_numeric) {
        s = stripped.trim_start().to_string();
    }
    let s: String = s
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    let key = s
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    if key.is_empty() { None } else { Some(key) }
}

/// (prose word count, cleaned leaf heading) for a chunk. Prose strips front
/// matter and ATX heading lines so heading-only stubs score near zero.
#[cfg(feature = "embed")]
fn chunk_prose_stats(text: &str, heading_json: &str) -> (usize, Option<String>) {
    let body = text.strip_prefix("---").and_then(|r| {
        r.find("\n---\n")
            .map(|i| &r[i + 5..])
            .or_else(|| r.find("\n...\n").map(|i| &r[i + 5..]))
    });
    let body = body.unwrap_or(text);
    let words = body
        .lines()
        .filter(|line| {
            let t = line.trim();
            !t.starts_with('#')
        })
        .flat_map(|line| {
            line.split(|c: char| !c.is_alphanumeric())
                .filter(|w| !w.is_empty())
        })
        .count();
    let leaf = serde_json::from_str::<Vec<String>>(heading_json)
        .ok()
        .and_then(|parts| parts.last().cloned())
        .and_then(|h| clean_heading_key(&h));
    (words, leaf)
}

/// Decode a stored vec0 value into f32s. Handles raw little-endian blobs and
/// the JSON-array text form some sqlite-vec versions return.
#[cfg(feature = "embed")]
fn decode_embedding(value: &rusqlite::types::Value) -> Option<Vec<f32>> {
    use rusqlite::types::Value;
    match value {
        Value::Blob(b) if b.len() % 4 == 0 => Some(
            b.chunks_exact(4)
                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect(),
        ),
        Value::Text(s) => serde_json::from_str::<Vec<f32>>(s).ok(),
        _ => None,
    }
}

/// True when `dest` is `rel` after undoing a doubled source-directory prefix
/// (legacy index output). Kept in sync with `graph::resolve_dest`.
fn legacy_dest_matches(src_path: &str, dest: &str, rel: &str) -> bool {
    let src_dir = src_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    if src_dir.is_empty() {
        return false;
    }
    dest.strip_prefix(src_dir)
        .and_then(|r| r.strip_prefix('/'))
        .is_some_and(|rest| rest == rel)
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct AuditEntry {
    pub id: i64,
    pub created_at: String,
    pub op: String,
    pub note_id: String,
    pub detail: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct DeletedNote {
    pub note_id: String,
    pub path: String,
    pub deleted_at: String,
    pub reason: Option<String>,
}

/// One merge/dedupe candidate group (read-only proposal): either notes
/// sharing a title or notes sharing byte-identical chunk text.
#[derive(Debug, Clone, serde::Serialize)]
pub struct DuplicateCluster {
    /// "title" | "identical-text".
    pub kind: String,
    /// Title, or first 120 chars of the shared text.
    pub key: String,
    pub count: usize,
    pub paths: Vec<String>,
}

/// Defense-in-depth path check inside the store (callers validate via Vault first).
fn check_rel(rel: &str) -> Result<()> {
    if rel.is_empty() || rel.starts_with('/') || rel.starts_with('\\') {
        bail!("invalid vault-relative path: {rel}");
    }
    if rel.len() >= 2 && rel.as_bytes()[1] == b':' {
        bail!("invalid vault-relative path: {rel}");
    }
    for comp in rel.replace('\\', "/").split('/') {
        if comp == ".." {
            bail!("path escapes vault root: {rel}");
        }
    }
    if !rel.to_ascii_lowercase().ends_with(".md") {
        bail!("only .md notes are addressable in v1: {rel}");
    }
    Ok(())
}

/// Reliable-recall freshness shared by search, context, status and checkpoints.
/// `reliable_recall` is true only when every live chunk has a vector and the
/// semantic layer is current; raw counts stay available for diagnostics.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Freshness {
    pub reliable_recall: bool,
    /// "fresh" when reliable_recall is true, otherwise "incomplete".
    pub status: String,
    pub chunks_embedded: usize,
    pub chunks_total: usize,
    pub chunks_pending: usize,
    pub semantic_stale: bool,
    pub semantic_built_at: Option<String>,
    pub last_intake_at: Option<String>,
    /// True while another bounded intake worker holds the vault lease.
    pub intake_in_progress: bool,
    /// Human-readable warning when processing is incomplete.
    pub warning: Option<String>,
    pub next_action: Option<String>,
}

impl Freshness {
    pub fn from_parts(
        chunks_embedded: usize,
        chunks_total: usize,
        semantic_stale: bool,
        semantic_built_at: Option<String>,
        last_intake_at: Option<String>,
        intake_in_progress: bool,
    ) -> Self {
        let chunks_pending = chunks_total.saturating_sub(chunks_embedded);
        let reliable_recall = chunks_pending == 0 && !semantic_stale;
        let last = last_intake_at
            .clone()
            .unwrap_or_else(|| "never".to_string());
        let warning = if reliable_recall {
            None
        } else {
            let semantic = if semantic_stale { "stale" } else { "current" };
            let active = if intake_in_progress {
                "; an intake worker is running \u{2014} wait and check status instead of starting another"
            } else {
                ""
            };
            Some(format!(
                "index processing incomplete: {} of {} chunks pending embedding; semantic layer {}; last intake {}{}",
                chunks_pending, chunks_total, semantic, last, active
            ))
        };
        let next_action = if reliable_recall {
            None
        } else if intake_in_progress {
            Some(
                "An intake is already running for this vault: wait and call status/checkpoint again; do not start concurrent intake"
                    .to_string(),
            )
        } else {
            Some(
                "Run memor_intake_vault (bounded; call again until completed) or memor_checkpoint; CLI: `memor intake`"
                    .to_string(),
            )
        };
        Self {
            reliable_recall,
            status: if reliable_recall {
                "fresh"
            } else {
                "incomplete"
            }
            .to_string(),
            chunks_embedded,
            chunks_total,
            chunks_pending,
            semantic_stale,
            semantic_built_at,
            last_intake_at,
            intake_in_progress,
            warning,
            next_action,
        }
    }
}

/// Cooperative single-flight intake lease shared across processes via vault meta.
#[derive(Debug, Clone, serde::Serialize)]
pub struct IntakeLeaseInfo {
    pub owner: String,
    pub started_at: String,
    pub heartbeat_at: String,
    pub age_ms: i64,
    pub ttl_ms: i64,
    pub stale: bool,
    pub pending_chunks: usize,
}

/// Intake lease TTL; workers refresh it after every embedded batch.
pub const INTAKE_LEASE_TTL_MS: i64 = 60_000;

/// Build a unique lease owner id scoped to a surface/process.
pub fn intake_owner(scope: &str) -> String {
    format!("{scope}:pid={}:{}", std::process::id(), Uuid::new_v4())
}

/// Render a structured checkpoint note (one step for commit, branch,
/// verification summary and open follow-ups). Shared by CLI and MCP.
pub fn render_checkpoint_note(
    date: &str,
    reason: Option<&str>,
    commit: Option<&str>,
    branch: Option<&str>,
    summary: Option<&str>,
    verification: Option<&str>,
    follow_ups: &[String],
) -> String {
    let mut out = format!(
        "# Checkpoint \u{2014} {date}\n\n- date: {date}\n- reason: {}\n",
        reason
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .unwrap_or("checkpoint")
    );
    if let Some(c) = commit.map(str::trim).filter(|c| !c.is_empty()) {
        out.push_str(&format!("- commit: {c}\n"));
    }
    if let Some(b) = branch.map(str::trim).filter(|b| !b.is_empty()) {
        out.push_str(&format!("- branch: {b}\n"));
    }
    if let Some(s) = summary.map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!("\n## Summary\n\n{s}\n"));
    }
    if let Some(v) = verification.map(str::trim).filter(|v| !v.is_empty()) {
        out.push_str(&format!("\n## Verification\n\n{v}\n"));
    }
    let follow: Vec<&str> = follow_ups
        .iter()
        .map(|f| f.trim())
        .filter(|f| !f.is_empty())
        .collect();
    if !follow.is_empty() {
        out.push_str("\n## Open follow-ups\n\n");
        for item in follow {
            out.push_str(&format!("- {item}\n"));
        }
    }
    out
}

/// Compact checkpoint-oriented status summary: only what blocks reliable recall.
#[derive(Debug, Clone, serde::Serialize)]
pub struct StatusSummary {
    pub reliable_recall: bool,
    /// "ready" or "needs_processing".
    pub verdict: String,
    pub blockers: Vec<String>,
    pub next_action: Option<String>,
    pub last_intake_at: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Status {
    /// Checkpoint-oriented summary first so agents see blockers, not raw counts.
    pub summary: StatusSummary,
    pub freshness: Freshness,
    pub notes: usize,
    pub chunks: usize,
    pub revisions: usize,
    pub deleted: usize,
    pub links: usize,
    pub db_size_bytes: u64,
    pub schema_version: String,
    /// Files skipped by the shared walker on the last status computation,
    /// by reason (recomputed on demand; no new table).
    #[serde(default)]
    pub skipped: SkippedCounts,
    /// Live chunks that have a stored embedding vector.
    pub chunks_embedded: usize,
    /// Live chunks still awaiting embedding.
    pub chunks_pending: usize,
    /// True when the semantic edge layer is missing, dirty, or behind the
    /// latest note changes / pending embeddings.
    pub semantic_stale: bool,
    pub semantic_built_at: Option<String>,
    pub edges_by_layer: std::collections::BTreeMap<String, usize>,
    /// Unlinked notes split by state: pending, no_candidate, candidate,
    /// rejected, standalone. `linked` is the remainder.
    pub orphan_states: std::collections::BTreeMap<String, usize>,
    pub orphan_total: usize,
    pub last_intake_at: Option<String>,
}

/// A persisted decision that an unlinked note is intentionally standalone.
/// Keyed by stable note id; stored in `.memor/standalone-decisions.jsonl`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct StandaloneDecision {
    pub note_id: String,
    pub path: String,
    pub reason: String,
    pub at: String,
}

/// One unlinked note with its state and plain-language reason.
#[derive(Debug, Clone, serde::Serialize)]
pub struct OrphanNote {
    pub note_id: String,
    pub path: String,
    pub title: String,
    pub state: String,
    pub why: String,
    pub chunks: usize,
    pub embedded_chunks: usize,
    pub edges: usize,
    pub updated_at: String,
}

/// Health + state report for unlinked notes (no-link notes only in `notes`).
#[derive(Debug, Clone, serde::Serialize)]
pub struct OrphanReport {
    pub total_notes: usize,
    pub orphan_total: usize,
    pub states: std::collections::BTreeMap<String, usize>,
    pub notes: Vec<OrphanNote>,
    pub chunks: usize,
    pub embedded_chunks: usize,
    pub pending_chunks: usize,
    pub semantic_stale: bool,
    pub semantic_built_at: Option<String>,
    pub last_intake_at: Option<String>,
}

/// Result of processing pending vectors + semantic layer after a scan.
#[cfg(feature = "embed")]
#[derive(Debug, Clone, serde::Serialize)]
pub struct ProcessReport {
    pub completed: bool,
    pub stop_reason: Option<String>,
    pub embedded_chunks: usize,
    pub pending_before: usize,
    pub pending_after: usize,
    pub semantic_edges: usize,
    pub communities: usize,
}

/// Result of one `memor intake` pass: scan -> embed -> semantic -> communities.
#[derive(Debug, Clone, serde::Serialize)]
pub struct IntakeReport {
    pub completed: bool,
    pub stop_reason: Option<String>,
    pub changed_notes: usize,
    pub embedded_chunks: usize,
    pub pending_before: usize,
    pub pending_after: usize,
    pub next_action: Option<String>,
    pub semantic_edges: usize,
    pub communities: usize,
    pub notes: usize,
    pub chunks: usize,
    pub orphan_total: usize,
    pub orphan_states: std::collections::BTreeMap<String, usize>,
    pub status: Status,
}

/// Extended result of `scan_with_excludes`: index deltas plus skip and purge
/// accounting for the skipped-file report.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ScanReport {
    pub changed: usize,
    pub total_chunks: usize,
    pub skipped: SkippedCounts,
    pub excluded_purged: usize,
    /// Vault-relative skipped paths; only populated with `verbose = true`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_paths: Vec<String>,
    /// Notes re-chunked for chunker drift (rebuild only).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rechunked: usize,
    /// DB snapshot taken before the rebuild (rebuild only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<std::path::PathBuf>,
    /// Live chunks that have a stored embedding vector.
    pub chunks_embedded: usize,
    /// Live chunks still awaiting embedding.
    pub chunks_pending: usize,
    /// True when the semantic edge layer is missing, dirty, or behind the
    /// latest note changes / pending embeddings.
    pub semantic_stale: bool,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// Stale-index and consistency diagnostics (M3): compares the catalog
/// against the actual files, the FTS index, the vector store, and trash.
#[derive(Debug, Clone, serde::Serialize)]
pub struct DoctorIssue {
    /// missing-file | untracked-file | symlink | fts-drift | trash-missing |
    /// unrecoverable-delete | vectors-pending | stray-model-cache |
    /// self-superseded | dangling-superseded | supersede-chain |
    /// duplicate-title | enumeration-capped
    pub kind: String,
    pub path: String,
    pub detail: String,
    pub severity: String,
}

/// Hard cap shared by `list` / `list_deleted` / `audit` (`limit.min(1000)`).
/// Enumeration past this silently truncates — recency, timeline, and
/// search stay bounded by design.
pub const LIST_CAP: usize = 1000;

/// Warn threshold: headroom so vaults approaching the cap can act first.
pub const LIST_CAP_WARN_AT: usize = 800;

/// Warn-only enumeration-cap check (retro #1 truncation risk): `None`
/// under the warn threshold, `Some(warn)` at/over it. Pure — unit-tested
/// without building a 1000-note fixture.
pub fn enumeration_cap_warning(live_notes: usize) -> Option<DoctorIssue> {
    if live_notes < LIST_CAP_WARN_AT {
        return None;
    }
    let detail = if live_notes >= LIST_CAP {
        format!(
            "{live_notes} live notes meet/over the list cap ({LIST_CAP}): `list` truncates enumeration — use targeted search/read instead of full dumps"
        )
    } else {
        format!(
            "{live_notes} live notes approaching the list cap ({LIST_CAP}): enumeration truncates past it — prefer search/read over full dumps"
        )
    };
    Some(DoctorIssue {
        kind: "enumeration-capped".into(),
        path: String::new(),
        detail,
        severity: "warn".into(),
    })
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct DoctorReport {
    pub ok: bool,
    pub notes: usize,
    pub issues: Vec<DoctorIssue>,
    /// Informational (never an error): where the embedding model lives.
    #[serde(default)]
    pub model_cache: ModelCacheInfo,
}

/// Effective embedding-model cache as reported by `doctor`: which directory
/// the model loads from (or would load from), where that choice came from,
/// and whether it exists on disk.
#[derive(Debug, Clone, serde::Serialize, Default)]
pub struct ModelCacheInfo {
    /// Effective cache dir: `HF_HOME` when set, else explicit
    /// `FASTEMBED_CACHE_DIR`, else the per-user default ("" when no home
    /// can be found and resolution fails).
    pub path: String,
    /// hf_home | fastembed_cache_dir | default | unresolved
    pub source: String,
    pub exists: bool,
    pub size_bytes: u64,
}

impl Store {
    pub fn doctor(&self) -> Result<DoctorReport> {
        let mut issues = Vec::new();
        // Excluded paths are invisible to the index, so they are invisible to
        // doctor too: the same matcher scan uses, loaded from the same file.
        let excludes = ExcludeSet::load(&self.vault_root, &[]);

        // 1. Indexed but missing on disk (and not tombstoned).
        // Symlink/junction in place of a note is a distinct error: links
        // are never indexed, so the catalog entry is stale either way.
        let live: Vec<(String, String)> = self
            .conn
            .prepare("SELECT id, path FROM notes WHERE deleted = 0")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for (id, path) in &live {
            if excludes.matches_rel(path) {
                continue;
            }
            match self.dir.symlink_metadata(path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    issues.push(DoctorIssue {
                        kind: "missing-file".into(),
                        path: path.clone(),
                        detail: format!(
                            "note {id} indexed but absent on disk; run scan to tombstone"
                        ),
                        severity: "error".into(),
                    });
                }
                Err(e) => {
                    tracing::warn!("doctor skipping {path}: {e:#}");
                }
                Ok(md) if md.file_type().is_symlink() => {
                    issues.push(DoctorIssue {
                        kind: "symlink".into(),
                        path: path.clone(),
                        detail: format!(
                            "note {id} is a symlink; links are never indexed — replace with a regular file or delete, then scan"
                        ),
                        severity: "error".into(),
                    });
                }
                Ok(_) => {}
            }
        }

        // 2. On-disk Markdown with no catalog row at all. Same shared walker
        // as scan, so excluded paths are pruned here too and never reported
        // as untracked.
        let mut indexed: std::collections::HashSet<String> = self
            .conn
            .prepare("SELECT path FROM notes")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<std::result::Result<std::collections::HashSet<_>, _>>()?;
        let walk = walk_vault(&self.vault_root, &excludes, false)?;
        for abs in walk.files {
            let rel = abs
                .strip_prefix(&self.vault_root)
                .unwrap_or(&abs)
                .to_string_lossy()
                .replace('\\', "/");
            if !indexed.remove(&rel) {
                issues.push(DoctorIssue {
                    kind: "untracked-file".into(),
                    path: rel.clone(),
                    detail: "on disk but not indexed; run scan".into(),
                    severity: "error".into(),
                });
            }
        }

        // 3. FTS row count must match chunk count (deleted notes keep chunks
        //    AND fts rows; both are excluded from search via the notes join).
        let chunks: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM chunks", [], |r| r.get(0))?;
        let fts: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM chunks_fts", [], |r| r.get(0))?;
        if chunks != fts {
            issues.push(DoctorIssue {
                kind: "fts-drift".into(),
                path: String::new(),
                detail: format!("{chunks} chunks but {fts} FTS rows; run rebuild (a snapshot is taken automatically to .memor/backups/)"),
                severity: "error".into(),
            });
        }

        // 3b. Chunker drift: chunks built by an older chunker (or an unknown
        // one, when the marker is absent) predate paragraph-splitting fixes.
        // Warning only: search still works, and `validate` stays green.
        let marker = self.get_meta(CHUNKER_VERSION_KEY)?;
        if chunks > 0 && marker.as_deref() != Some(CHUNKER_VERSION) {
            issues.push(DoctorIssue {
                kind: "stale-chunker".into(),
                path: String::new(),
                detail: format!(
                    "chunks built by chunker {} (binary expects {}); run rebuild to re-chunk in place (note IDs and history are preserved; a snapshot is taken automatically to .memor/backups/)",
                    marker.as_deref().unwrap_or("unknown"),
                    CHUNKER_VERSION
                ),
                severity: "warn".into(),
            });
        }

        // 4. Every tombstone should be restorable: trash file or chunks.
        let tombs: Vec<(String, String)> = self
            .conn
            .prepare("SELECT note_id, previous_path FROM tombstones")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for (id, path) in &tombs {
            let trash_rel = format!(".memor/trash/{id}.md");
            if self.dir.try_exists(&trash_rel).unwrap_or(false) {
                continue;
            }
            let chunked: i64 = self.conn.query_row(
                "SELECT COUNT(*) FROM chunks WHERE note_id = ?1",
                params![id],
                |r| r.get(0),
            )?;
            if chunked > 0 {
                issues.push(DoctorIssue {
                    kind: "trash-missing".into(),
                    path: path.clone(),
                    detail: "trash file gone; restore reassembles best-effort from chunks".into(),
                    severity: "warn".into(),
                });
            } else {
                issues.push(DoctorIssue {
                    kind: "unrecoverable-delete".into(),
                    path: path.clone(),
                    detail: "no trash file and no chunks; restore will fail".into(),
                    severity: "error".into(),
                });
            }
        }

        // 5. Vector coverage (embed build only; plain scan leaves these pending by design).
        #[cfg(feature = "embed")]
        {
            let tables: i64 = self
                .conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('vec_chunks','vec_map')",
                    [],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if tables != 2 {
                let chunks: i64 = self
                    .conn
                    .query_row("SELECT COUNT(*) FROM chunks", [], |r| r.get(0))
                    .unwrap_or(0);
                if chunks > 0 {
                    issues.push(DoctorIssue {
                        kind: "vectors-pending".into(),
                        path: String::new(),
                        detail: format!("no vector store for {chunks} chunks; run `memor embed`"),
                        severity: "warn".into(),
                    });
                }
            } else {
                let uncovered: i64 = self
                    .conn
                    .query_row(
                        "SELECT COUNT(*) FROM chunks c LEFT JOIN vec_map m ON m.chunk_id = c.id WHERE m.rowid IS NULL",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap_or(0);
                if uncovered > 0 {
                    issues.push(DoctorIssue {
                        kind: "vectors-pending".into(),
                        path: String::new(),
                        detail: format!("{uncovered} chunks without vectors; run `memor embed`"),
                        severity: "warn".into(),
                    });
                }
            }
        }

        let notes = live.len();

        // 5b. Janitor supersede links (file-canonical, v2): warn, never error.
        // Index honesty keeps both versions; these links maintenance, not truth.
        let sups: Vec<(String, String)> = self
            .conn
            .prepare("SELECT path, superseded_by FROM notes WHERE deleted = 0 AND superseded_by IS NOT NULL")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for (path, target) in &sups {
            if path == target {
                issues.push(DoctorIssue {
                    kind: "self-superseded".into(),
                    path: path.clone(),
                    detail: "superseded_by points to itself; cleared on next scan".into(),
                    severity: "warn".into(),
                });
                continue;
            }
            let target_live: bool = self
                .conn
                .query_row(
                    "SELECT COUNT(*) FROM notes WHERE path = ?1 AND deleted = 0",
                    params![target],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap_or(0)
                > 0;
            if !target_live {
                issues.push(DoctorIssue {
                    kind: "dangling-superseded".into(),
                    path: path.clone(),
                    detail: format!("superseded_by target missing or deleted: {target}"),
                    severity: "warn".into(),
                });
                continue;
            }
            let target_stale: bool = self
                .conn
                .query_row(
                    "SELECT COUNT(*) FROM notes WHERE path = ?1 AND deleted = 0 AND superseded_by IS NOT NULL",
                    params![target],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap_or(0)
                > 0;
            if target_stale {
                issues.push(DoctorIssue {
                    kind: "supersede-chain".into(),
                    path: path.clone(),
                    detail: format!(
                        "superseded_by target is itself stale: {target}; follow the chain"
                    ),
                    severity: "warn".into(),
                });
            }
        }

        // 5c. Duplicate-title clusters (merge/dedupe proposal, read-only).
        // Same title, different paths = candidate twins; agent decides merge.
        let dups: Vec<(String, i64)> = self
            .conn
            .prepare(
                "SELECT title, COUNT(*) c FROM notes WHERE deleted = 0 GROUP BY title HAVING c > 1 ORDER BY c DESC LIMIT 20",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for (title, count) in &dups {
            issues.push(DoctorIssue {
                kind: "duplicate-title".into(),
                path: String::new(),
                detail: format!(
                    "{count} live notes share title {title:?}; inspect for merge/dedupe"
                ),
                severity: "warn".into(),
            });
        }

        // 5d. Enumeration cap honesty (retro #1 truncation risk): `list`
        // caps at 1000, so vaults at/over the cap silently truncate
        // enumeration. Warn-only — `validate` stays green; recency,
        // timeline, and search are bounded by design and unaffected.
        if let Some(issue) = enumeration_cap_warning(notes) {
            issues.push(issue);
        }

        // 6. Model cache (informational + stray warnings): the effective
        // cache path, whether it exists and its size, plus warn-level
        // issues for `.fastembed_cache` leftovers under the vault root or
        // the process working directory. Warnings only — `validate` stays
        // green and non-embedding commands are unaffected.
        let model_cache = self.model_cache_info();
        issues.extend(self.stray_model_cache_issues());

        let ok = !issues.iter().any(|i| i.severity == "error");
        Ok(DoctorReport {
            ok,
            notes,
            issues,
            model_cache,
        })
    }

    /// Effective model-cache report for `doctor`: resolved path, source,
    /// existence, and size, plus warn-level stray-cache issues for
    /// `.fastembed_cache` leftovers under the vault root or the process
    /// working directory. Informational only — strays are warnings, and an
    /// unresolvable home does not fail `doctor` (only embedding paths fail).
    fn model_cache_info(&self) -> ModelCacheInfo {
        let (path, source) = match crate::embed::resolve_model_cache() {
            Ok(r) => (r.path, r.source.as_str().to_string()),
            Err(_) => (std::path::PathBuf::new(), "unresolved".to_string()),
        };
        let (exists, size_bytes) = model_cache_dir_size(&path);
        ModelCacheInfo {
            path: path.to_string_lossy().to_string(),
            source,
            exists,
            size_bytes,
        }
    }

    /// Warn-level strays for `doctor`: `.fastembed_cache` leftovers under
    /// the vault root or the process working directory (fastembed's old
    /// cwd-relative default). Never flags the effective cache dir itself.
    fn stray_model_cache_issues(&self) -> Vec<DoctorIssue> {
        let effective = match crate::embed::resolve_model_cache() {
            Ok(r) => r.path,
            Err(_) => std::path::PathBuf::new(),
        };
        let cwd = std::env::current_dir().unwrap_or_else(|_| self.vault_root.clone());
        let shared = if effective.as_os_str().is_empty() {
            "the configured model cache".to_string()
        } else {
            format!("the shared cache at {}", effective.display())
        };
        crate::embed::stray_model_caches(&self.vault_root, &cwd, &effective)
            .into_iter()
            .map(|stray| DoctorIssue {
                kind: "stray-model-cache".into(),
                path: stray.to_string_lossy().to_string(),
                detail: format!(
                    "stray embedding-model cache at {} (leftover from the old \
                     cwd-relative default); safe to delete after confirming {} works",
                    stray.display(),
                    shared
                ),
                severity: "warn".into(),
            })
            .collect()
    }
}

/// Existence + recursive file-byte size of a model cache directory.
/// Missing (or empty-path) dirs report `(false, 0)`; unreadable entries
/// are skipped rather than failing `doctor`.
fn model_cache_dir_size(path: &Path) -> (bool, u64) {
    if path.as_os_str().is_empty() || !path.is_dir() {
        return (false, 0);
    }
    let mut size = 0u64;
    for entry in walkdir::WalkDir::new(path)
        .min_depth(1)
        .into_iter()
        .flatten()
    {
        if entry.file_type().is_file() {
            size += entry.metadata().map(|m| m.len()).unwrap_or(0);
        }
    }
    (true, size)
}

/// Wrap a lock-contention failure with the vault path and a retry hint.
/// Passes every other error through untouched.
fn map_busy_error(root: &Path, err: anyhow::Error) -> anyhow::Error {
    if format!("{err:#}").contains("database is locked") {
        err.context(format!(
            "another memor process may be writing to the vault at {}; wait a moment and retry the command",
            root.display()
        ))
    } else {
        err
    }
}

/// Register sqlite-vec once per process. Must run BEFORE any connection is
/// opened: `sqlite3_auto_extension` only affects subsequently opened connections.
#[cfg(feature = "embed")]
fn register_vec_extension() {
    use std::sync::Once;
    static REGISTER_VEC: Once = Once::new();
    REGISTER_VEC.call_once(|| {
        let raw = unsafe {
            std::mem::transmute::<*const (), rusqlite::auto_extension::RawAutoExtension>(
                sqlite_vec::sqlite3_vec_init as *const (),
            )
        };
        let _ = unsafe { rusqlite::auto_extension::register_auto_extension(raw) };
    });
}

#[cfg(not(feature = "embed"))]
fn register_vec_extension() {}

/// Split a GROUP_CONCAT tab-joined list back into sorted values.
fn split_list(joined: Option<String>) -> Vec<String> {
    let Some(s) = joined else {
        return Vec::new();
    };
    let mut v: Vec<String> = s.split('\t').map(|t| t.to_string()).collect();
    v.sort();
    v
}

fn sanitize_fts_query(q: &str) -> Option<String> {
    // Quote each term so special FTS5 chars in error messages / code don't break MATCH.
    // Drop English stopwords and 1-char fragments: they match everywhere and
    // drown out the discriminative terms (precision for unanswerable queries).
    // Single-term queries are never filtered: exact identifiers must always work.
    let raw: Vec<String> = q
        .split_whitespace()
        .take(20)
        .map(|t| t.replace('"', ""))
        .filter(|t| !t.is_empty())
        .collect();
    if raw.is_empty() {
        return None;
    }
    let terms: Vec<String> = if raw.len() == 1 {
        raw
    } else {
        raw.into_iter()
            .filter(|t| t.len() > 1 && !is_stopword(t))
            .collect()
    };
    if terms.is_empty() {
        return None;
    }
    Some(
        terms
            .into_iter()
            .map(|t| format!("\"{t}\""))
            .collect::<Vec<_>>()
            .join(" OR "),
    )
}

fn is_stopword(t: &str) -> bool {
    matches!(
        t.to_ascii_lowercase().as_str(),
        "a" | "an"
            | "the"
            | "is"
            | "are"
            | "was"
            | "were"
            | "be"
            | "been"
            | "being"
            | "what"
            | "when"
            | "where"
            | "who"
            | "whom"
            | "whose"
            | "how"
            | "why"
            | "which"
            | "that"
            | "this"
            | "these"
            | "those"
            | "it"
            | "its"
            | "of"
            | "in"
            | "on"
            | "at"
            | "to"
            | "for"
            | "with"
            | "and"
            | "from"
            | "into"
            | "does"
            | "do"
            | "did"
            | "have"
            | "has"
            | "had"
            | "will"
            | "would"
            | "should"
            | "could"
            | "can"
            | "may"
            | "might"
            | "must"
            | "shall"
            | "many"
            | "much"
            | "more"
            | "most"
            | "such"
            | "than"
            | "then"
            | "them"
            | "they"
            | "there"
            | "here"
            | "per"
    )
}

#[allow(dead_code)]
fn _revision_origin_label(o: &RevisionOrigin) -> &'static str {
    match o {
        RevisionOrigin::Created => "created",
        RevisionOrigin::Updated => "updated",
        RevisionOrigin::Moved => "moved",
        RevisionOrigin::Deleted => "deleted",
        RevisionOrigin::External => "external",
        RevisionOrigin::Restored => "restored",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::Vault;

    fn test_store(name: &str) -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().expect("tempdir");
        let vault_path = dir.path().join(name);
        let vault = Vault::open(&vault_path).expect("open vault");
        let store = Store::open(&vault).expect("open store");
        (dir, store)
    }

    #[test]
    fn create_update_conflict_roundtrip() {
        let (_tmp, mut store) = test_store("vault1");
        let note = store.create_note("notes/a.md", "# A\n\nhello\n").unwrap();
        assert_eq!(note.path, "notes/a.md");

        // Wrong expected revision -> conflict, nothing written.
        let err = store
            .update_note("notes/a.md", "# A\n\nchanged\n", "bogus", None)
            .unwrap_err();
        assert!(err.to_string().contains("revision conflict"), "{err}");

        // Correct CAS succeeds.
        let rev = note.revision_id.to_string();
        let updated = store
            .update_note("notes/a.md", "# A\n\nchanged\n", &rev, Some("test"))
            .unwrap();
        assert_ne!(updated.revision_id, note.revision_id);
        let (_, text) = store.read_note_by_path("notes/a.md").unwrap().unwrap();
        assert!(text.contains("changed"));

        // Duplicate create refused.
        assert!(store.create_note("notes/a.md", "other").is_err());
    }

    #[test]
    fn move_preserves_identity() {
        let (_tmp, mut store) = test_store("vault2");
        let note = store.create_note("a.md", "# A\n\nx\n").unwrap();
        let moved = store.move_note("a.md", "sub/b.md").unwrap();
        assert_eq!(moved.id, note.id);
        assert_eq!(moved.path, "sub/b.md");
        assert!(store.read_note_by_path("a.md").unwrap().is_none());
    }

    #[test]
    fn delete_requires_confirm_and_restores() {
        let (_tmp, mut store) = test_store("vault3");
        let note = store.create_note("d.md", "# D\n\nbye\n").unwrap();
        let rev = note.revision_id.to_string();

        // No confirm -> refused.
        assert!(store.delete_note("d.md", &rev, false, None).is_err());
        // Wrong expected -> conflict.
        assert!(store.delete_note("d.md", "bogus", true, None).is_err());

        store
            .delete_note("d.md", &rev, true, Some("cleanup"))
            .unwrap();
        assert!(store.read_note_by_path("d.md").unwrap().is_none());
        // Deleted notes are excluded from search.
        assert!(store.fts_search("bye", 10).unwrap().is_empty());

        let restored = store.restore_note("d.md").unwrap();
        assert_eq!(restored.id, note.id);
        let (_, text) = store.read_note_by_path("d.md").unwrap().unwrap();
        assert!(text.contains("bye"));
    }

    #[test]
    fn crlf_note_round_trips_through_chunk_reassembly() {
        // `reconstruct_from_chunks` (store.rs) is the only path that writes
        // reassembled chunk text to disk (trash-missing restore fallback).
        // A single-chunk CRLF note must come back byte-identical.
        // (`read_section` only displays joined chunk text; it never writes.)
        let (_tmp, mut store) = test_store("vault-crlf-rt");
        let original = "# T\r\n\r\nBody here.";
        let note = store.create_note("crlf.md", original).unwrap();
        assert_eq!(
            std::fs::read(store.vault_root.join("crlf.md")).unwrap(),
            original.as_bytes()
        );
        let rev = note.revision_id.to_string();
        store.delete_note("crlf.md", &rev, true, None).unwrap();
        // Trash file holds the identical bytes (normal path); drop it to
        // force the chunk-reassembly fallback.
        let trash = store.trash_rel(&note.id);
        assert_eq!(
            std::fs::read(store.vault_root.join(&trash)).unwrap(),
            original.as_bytes()
        );
        std::fs::remove_file(store.vault_root.join(&trash)).unwrap();
        let restored = store.restore_note("crlf.md").unwrap();
        assert_eq!(restored.id, note.id);
        assert_eq!(
            std::fs::read(store.vault_root.join("crlf.md")).unwrap(),
            original.as_bytes()
        );
    }

    fn chunk_ids(store: &Store) -> Vec<String> {
        store
            .conn
            .prepare("SELECT id FROM chunks ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap()
    }

    fn table_count(store: &Store, table: &str) -> i64 {
        store
            .conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    fn audit_ops(store: &Store) -> Vec<String> {
        store
            .audit_log(10000, None)
            .unwrap()
            .iter()
            .map(|e| e.op.clone())
            .collect()
    }

    fn backup_files(store: &Store) -> Vec<std::path::PathBuf> {
        let dir = store.vault_root.join(".memor/backups");
        let mut out: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
            .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.path()).collect())
            .unwrap_or_default();
        out.sort();
        out
    }

    #[test]
    fn rebuild_preserves_identity_no_dup_audit() {
        let (_tmp, mut store) = test_store("vault-rebuild-id");
        let a = store.create_note("a.md", "# A\n\nhello\n").unwrap();
        let b = store.create_note("b.md", "# B\n\nworld\n").unwrap();
        let audits_before = audit_ops(&store);
        let revs_before = table_count(&store, "revisions");
        store.rebuild().unwrap();
        let live: Vec<(String, String, String)> = store
            .conn
            .prepare("SELECT path, id, revision_id FROM notes WHERE deleted = 0")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap();
        let ids: std::collections::HashMap<String, (String, String)> =
            live.into_iter().map(|(p, i, r)| (p, (i, r))).collect();
        assert_eq!(ids.len(), 2);
        assert_eq!(ids["a.md"].0, a.id.to_string(), "UUID must survive rebuild");
        assert_eq!(ids["b.md"].0, b.id.to_string(), "UUID must survive rebuild");
        assert_eq!(ids["a.md"].1, a.revision_id.to_string());
        assert_eq!(ids["b.md"].1, b.revision_id.to_string());
        assert_eq!(table_count(&store, "revisions"), revs_before);
        // Exactly one new audit row (the rebuild itself): no external_create
        // duplicates for unchanged notes.
        let after = audit_ops(&store);
        assert_eq!(after.len(), audits_before.len() + 1, "{after:?}");
        assert_eq!(after[0], "rebuild");
        assert!(!after[1..].windows(1).any(|w| w[0] == "rebuild"));
    }

    #[test]
    fn rebuild_preserves_tombstone_and_restores() {
        let (_tmp, mut store) = test_store("vault-rebuild-tomb");
        let original = "# Gone\n\npoof\n";
        let note = store.create_note("gone.md", original).unwrap();
        let rev = note.revision_id.to_string();
        store.delete_note("gone.md", &rev, true, None).unwrap();
        assert_eq!(store.list_deleted(10).unwrap().len(), 1);
        store.rebuild().unwrap();
        let dead = store.list_deleted(10).unwrap();
        assert_eq!(dead.len(), 1, "tombstone must survive rebuild");
        assert_eq!(dead[0].path, "gone.md");
        let restored = store.restore_note("gone.md").unwrap();
        assert_eq!(restored.id, note.id);
        let (_, text) = store.read_note_by_path("gone.md").unwrap().unwrap();
        assert_eq!(text, original);
    }

    #[test]
    fn rebuild_restore_via_reassembly_after_rebuild() {
        let (_tmp, mut store) = test_store("vault-rebuild-reasm");
        let original = "# T\r\n\r\nBody here.";
        let note = store.create_note("crlf.md", original).unwrap();
        let rev = note.revision_id.to_string();
        store.delete_note("crlf.md", &rev, true, None).unwrap();
        // Trash missing: force the chunk-reassembly fallback.
        let trash = store.trash_rel(&note.id);
        std::fs::remove_file(store.vault_root.join(&trash)).unwrap();
        store.rebuild().unwrap();
        assert_eq!(store.list_deleted(10).unwrap().len(), 1);
        let restored = store.restore_note("crlf.md").unwrap();
        assert_eq!(restored.id, note.id);
        assert_eq!(
            std::fs::read(store.vault_root.join("crlf.md")).unwrap(),
            original.as_bytes()
        );
    }

    #[test]
    fn rebuild_handles_edited_deleted_new_on_disk() {
        let (_tmp, mut store) = test_store("vault-rebuild-disk");
        let a = store.create_note("a.md", "# A\n\nv1\n").unwrap();
        store.create_note("b.md", "# B\n\nbye\n").unwrap();
        // External edits without a scan: modify, delete, add.
        std::fs::write(store.vault_root.join("a.md"), "# A\n\nv2 edited\n").unwrap();
        std::fs::remove_file(store.vault_root.join("b.md")).unwrap();
        std::fs::write(store.vault_root.join("c.md"), "# C\n\nnew\n").unwrap();
        store.rebuild().unwrap();
        // Edited: same UUID, new revision, external_update audit.
        let (kept, _) = store.read_note_by_path("a.md").unwrap().unwrap();
        assert_eq!(kept.id, a.id, "edited note keeps its UUID");
        assert_ne!(kept.revision_id.to_string(), a.revision_id.to_string());
        // Deleted on disk: tombstoned like a normal scan.
        assert!(store.read_note_by_path("b.md").unwrap().is_none());
        let dead = store.list_deleted(10).unwrap();
        assert!(dead.iter().any(|d| d.path == "b.md"));
        // New file: normal external-create.
        assert!(store.read_note_by_path("c.md").unwrap().is_some());
        let ops = audit_ops(&store);
        assert!(ops.contains(&"external_update".to_string()), "{ops:?}");
        assert!(ops.contains(&"external_create".to_string()), "{ops:?}");
    }

    #[test]
    fn rebuild_purge_excluded_intact() {
        let (_tmp, mut store) = test_store("vault-rebuild-purge");
        store.create_note("keep.md", "# Keep\n\nstays\n").unwrap();
        std::fs::write(store.vault_root.join(".memorignore"), "drop\n").unwrap();
        std::fs::create_dir_all(store.vault_root.join("drop")).unwrap();
        std::fs::write(store.vault_root.join("drop/x.md"), "# X\n\ngone\n").unwrap();
        store.rebuild().unwrap();
        let paths: Vec<String> = store
            .list_notes(100)
            .unwrap()
            .into_iter()
            .map(|n| n.path)
            .collect();
        assert!(paths.contains(&"keep.md".to_string()));
        assert!(!paths.iter().any(|p| p == "drop/x.md"));
        // File untouched on disk, no tombstone (purge, not delete).
        assert!(store.vault_root.join("drop/x.md").exists());
        assert!(store.list_deleted(10).unwrap().is_empty());
    }

    #[test]
    fn rebuild_rechunks_crlf_keeping_uuid() {
        let (_tmp, mut store) = test_store("vault-rebuild-crlf");
        // Long CRLF note (>1200 chars so it must split): single section.
        let mut paras = vec![String::from("# Meadow")];
        for i in 0..12 {
            paras.push(format!("Paragraph {i} with enough words to push the section past the chunk cap steadily and then some more words."));
        }
        let crlf = paras.join("\r\n\r\n") + "\r\n";
        assert!(crlf.len() > 1200);
        let note = store.create_note("meadow.md", &crlf).unwrap();
        let before = table_count(&store, "chunks");
        assert!(before >= 2, "CRLF fix must split at scan time");
        store.rebuild().unwrap();
        let (kept, _) = store.read_note_by_path("meadow.md").unwrap().unwrap();
        assert_eq!(kept.id, note.id);
        assert_eq!(kept.revision_id.to_string(), note.revision_id.to_string());
        let after_ids = chunk_ids(&store);
        assert_eq!(after_ids.len() as i64, before, "same chunking, same chunks");
        // Chunk text keeps the file's own CRLF endings (verbatim).
        let texts: Vec<String> = store
            .conn
            .prepare("SELECT text FROM chunks ORDER BY start_byte")
            .unwrap()
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap();
        assert!(texts.iter().any(|t| t.contains("\r\n")));
    }

    #[test]
    fn rebuild_repairs_legacy_link_rows() {
        let (_tmp, mut store) = test_store("vault-relink-repair");
        store.create_note("notes/b.md", "# B\n").unwrap();
        store
            .create_note("notes/a.md", "# A\n\n[[notes/b.md]]\n")
            .unwrap();
        let a_id: String = store
            .conn
            .query_row("SELECT id FROM notes WHERE path = 'notes/a.md'", [], |r| {
                r.get(0)
            })
            .unwrap();
        // Simulate a row written by an older indexer.
        store
            .conn
            .execute("DELETE FROM links WHERE src_note = ?1", params![a_id])
            .unwrap();
        store
            .conn
            .execute(
                "INSERT INTO links (src_note, dest_path) VALUES (?1, ?2)",
                params![a_id, "notes/notes/b.md"],
            )
            .unwrap();
        store.rebuild().unwrap();
        let dest: String = store
            .conn
            .query_row(
                "SELECT dest_path FROM links WHERE src_note = ?1",
                params![a_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(dest, "notes/b.md");
    }

    #[test]
    fn rebuild_unchanged_vault_is_noop() {
        let (_tmp, mut store) = test_store("vault-rebuild-noop");
        store.create_note("a.md", "# A\n\nhello\n").unwrap();
        store.create_note("b.md", "# B\n\nworld\n").unwrap();
        let ids_before = chunk_ids(&store);
        let revs_before = table_count(&store, "revisions");
        let audits_before = audit_ops(&store).len();
        store.rebuild().unwrap();
        // No chunk churn for an unchanged vault: identical chunk IDs.
        assert_eq!(chunk_ids(&store), ids_before);
        assert_eq!(table_count(&store, "revisions"), revs_before);
        assert_eq!(audit_ops(&store).len(), audits_before + 1);
    }

    #[test]
    fn rebuild_takes_snapshot_and_prunes_retention() {
        let (_tmp, mut store) = test_store("vault-rebuild-snap");
        store.create_note("a.md", "# A\n\nhello\n").unwrap();
        for _ in 0..4 {
            store.rebuild().unwrap();
        }
        let files = backup_files(&store);
        // Last 3 kept, never the one just taken.
        assert_eq!(files.len(), 3, "{files:?}");
        assert!(files.iter().all(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("memor-backup-")
        }));
    }

    #[cfg(feature = "embed")]
    #[test]
    fn rebuild_keeps_vectors_for_unchanged_notes() {
        use crate::embed::StubEmbedder;
        let (_tmp, mut store) = test_store("vault-rebuild-vec");
        store.create_note("a.md", "# A\n\nhello world\n").unwrap();
        store.create_note("b.md", "# B\n\ngoodbye world\n").unwrap();
        let mut stub = StubEmbedder;
        store.embed_all(&mut stub, 500, None).unwrap();
        let vecs_before = store.vec_count().unwrap();
        assert!(vecs_before > 0);
        let ids_before = chunk_ids(&store);
        store.rebuild().unwrap();
        assert_eq!(chunk_ids(&store), ids_before, "no chunk churn");
        assert_eq!(store.vec_count().unwrap(), vecs_before, "no vector churn");
    }

    #[cfg(feature = "embed")]
    #[test]
    fn rebuild_purges_orphan_vectors() {
        use crate::embed::StubEmbedder;
        let (_tmp, mut store) = test_store("vault-rebuild-orphan");
        store.create_note("a.md", "# A\n\nhello world\n").unwrap();
        let mut stub = StubEmbedder;
        store.embed_all(&mut stub, 500, None).unwrap();
        let live_chunks = table_count(&store, "chunks") as usize;
        assert_eq!(store.vec_count().unwrap(), live_chunks);
        // Simulate drift: a chunk row disappears, its vector is orphaned.
        store
            .conn
            .execute(
                "DELETE FROM chunks WHERE id NOT IN (SELECT id FROM chunks LIMIT 1)",
                [],
            )
            .unwrap();
        store.rebuild().unwrap();
        store.embed_all(&mut stub, 500, None).unwrap();
        // No vec_map row without a live chunk; counts reconcile.
        let orphans: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM vec_map WHERE chunk_id NOT IN (SELECT id FROM chunks)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(orphans, 0);
        assert_eq!(
            store.vec_count().unwrap(),
            table_count(&store, "chunks") as usize
        );
    }

    #[test]
    fn default_excludes_skip_node_modules_but_keep_dotfolders() {
        let (_tmp, mut store) = test_store("vault-excl");
        std::fs::create_dir_all(store.vault_root.join("node_modules/pkg")).unwrap();
        std::fs::create_dir_all(store.vault_root.join(".github")).unwrap();
        std::fs::write(store.vault_root.join("node_modules/pkg/r.md"), "# R\n").unwrap();
        std::fs::write(store.vault_root.join(".github/c.md"), "# C\n").unwrap();
        std::fs::write(store.vault_root.join("keep.md"), "# Keep\n").unwrap();
        let report = store.scan_with_excludes(&[], false).unwrap();
        let paths: Vec<String> = store
            .list_notes(100)
            .unwrap()
            .into_iter()
            .map(|n| n.path)
            .collect();
        assert!(!paths.iter().any(|p| p.starts_with("node_modules/")));
        // Hidden folders other than the defaults stay indexed.
        assert!(paths.contains(&".github/c.md".to_string()));
        assert!(paths.contains(&"keep.md".to_string()));
        // Pruned dirs: node_modules + the store's own .memor (always excluded).
        assert_eq!(report.skipped.excluded_dirs, 2);
    }

    #[test]
    fn memorignore_purges_and_unexclude_reindexes() {
        let (_tmp, mut store) = test_store("vault-purge");
        std::fs::create_dir_all(store.vault_root.join(".github")).unwrap();
        std::fs::write(
            store.vault_root.join(".github/c.md"),
            "# C\n\nsee [keep](keep.md)\n",
        )
        .unwrap();
        std::fs::write(store.vault_root.join("keep.md"), "# Keep\n").unwrap();
        store.scan().unwrap();
        assert!(
            store
                .list_notes(100)
                .unwrap()
                .iter()
                .any(|n| n.path == ".github/c.md")
        );

        // Exclude via .memorignore: purged from every derived table, file kept.
        std::fs::write(store.vault_root.join(".memorignore"), ".github\n").unwrap();
        let report = store.scan_with_excludes(&[], false).unwrap();
        assert_eq!(report.excluded_purged, 1);
        assert!(store.vault_root.join(".github/c.md").exists());
        assert!(
            store
                .list_notes(100)
                .unwrap()
                .iter()
                .all(|n| n.path != ".github/c.md")
        );
        // No tombstone: purged notes stay out of deleted listings and restore.
        assert!(store.list_deleted(100).unwrap().is_empty());
        assert!(store.restore_note(".github/c.md").is_err());
        let log = store.audit_log(10, Some("excluded_purge")).unwrap();
        assert!(log.iter().any(|e| e.detail == ".github/c.md"));
        // Search and backlinks no longer see it.
        assert!(store.backlinks("keep.md").unwrap().is_empty());

        // Un-exclude: re-indexed as a normal new note on the next scan.
        std::fs::remove_file(store.vault_root.join(".memorignore")).unwrap();
        store.scan().unwrap();
        assert!(
            store
                .list_notes(100)
                .unwrap()
                .iter()
                .any(|n| n.path == ".github/c.md")
        );
        let log = store.audit_log(20, Some("external_create")).unwrap();
        assert!(log.iter().any(|e| e.detail == ".github/c.md"));
    }

    #[test]
    fn bom_note_end_to_end_citations_hit_original_bytes() {
        let (_tmp, mut store) = test_store("vault-bom");
        let raw = "\u{FEFF}# Bom Title\n\nNeedle fact: banana-penguin-42.\n";
        std::fs::write(store.vault_root.join("bom.md"), raw).unwrap();
        let (changed, _) = store.scan().unwrap();
        assert_eq!(changed, 1);
        let note = store
            .list_notes(10)
            .unwrap()
            .into_iter()
            .find(|n| n.path == "bom.md")
            .expect("bom note indexed");
        assert_eq!(note.title, "Bom Title");
        // FTS finds it under the first heading; cited lines come from the
        // original file bytes.
        let hits = store.fts_search("banana-penguin", 5).unwrap();
        assert!(!hits.is_empty());
        assert_eq!(hits[0].path, "bom.md");
        let raw_bytes = std::fs::read(store.vault_root.join("bom.md")).unwrap();
        let raw_text = String::from_utf8_lossy(&raw_bytes);
        let lines: Vec<&str> = raw_text.lines().collect();
        let cited =
            lines[(hits[0].start_line as usize - 1)..(hits[0].end_line as usize)].join("\n");
        assert!(cited.contains("banana-penguin-42"), "{cited}");
        // Section byte offsets address the original bytes (BOM = 3 bytes).
        let start: usize = store
            .conn
            .query_row(
                "SELECT start_byte FROM chunks WHERE note_id = ?1 ORDER BY start_byte LIMIT 1",
                rusqlite::params![note.id.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(start, 3);
        let end: i64 = store
            .conn
            .query_row(
                "SELECT end_byte FROM chunks WHERE note_id = ?1 ORDER BY start_byte LIMIT 1",
                rusqlite::params![note.id.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            String::from_utf8_lossy(&raw_bytes[start..end as usize]).contains("banana-penguin-42")
        );
        // read-section serves the stripped body.
        let section = store.read_section("bom.md", "Bom Title").unwrap().unwrap();
        assert!(section.contains("banana-penguin-42"));
    }

    #[test]
    fn create_update_preserve_bom_bytes() {
        // Write paths are BOM-transparent: content is stored verbatim, so an
        // agent round-tripping a note it read never adds or strips a BOM.
        // Parsing strips the BOM only in memory (see markdown::parse_note).
        let (_tmp, mut store) = test_store("vault-bomrw");
        let note = store
            .create_note("k.md", "\u{FEFF}# Kept\n\nbody\n")
            .unwrap();
        assert_eq!(note.title, "Kept");
        assert_eq!(
            &std::fs::read(store.vault_root.join("k.md")).unwrap()[..3],
            &[0xEF, 0xBB, 0xBF]
        );
        let updated = store
            .update_note(
                "k.md",
                "\u{FEFF}# Kept\n\nbody2\n",
                &note.revision_id.to_string(),
                None,
            )
            .unwrap();
        assert_eq!(updated.title, "Kept");
        assert_eq!(
            &std::fs::read(store.vault_root.join("k.md")).unwrap()[..3],
            &[0xEF, 0xBB, 0xBF]
        );
    }

    #[test]
    fn scan_never_modifies_project_files() {
        let (_tmp, mut store) = test_store("vault-hash");
        let path = store.vault_root.join("f.md");
        std::fs::write(&path, "# F\n\nbody\n").unwrap();
        store.scan().unwrap();
        let before = std::fs::read(&path).unwrap();
        let mtime_before = std::fs::metadata(&path).unwrap().modified().unwrap();
        // Second scan: identical hashes must leave the file byte-identical.
        store.scan().unwrap();
        store
            .scan_with_excludes(&["node_modules".to_string()], true)
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            mtime_before
        );
    }

    #[test]
    fn doctor_flags_missing_and_untracked() {
        let (_tmp, mut store) = test_store("vault7");
        store.create_note("kept.md", "# Kept\n\nstays\n").unwrap();
        store.create_note("gone.md", "# Gone\n\npoof\n").unwrap();
        // Externally delete one file, add an untracked one, no scan in between.
        std::fs::remove_file(store.vault_root.join("gone.md")).unwrap();
        std::fs::write(store.vault_root.join("new.md"), "# New\n\nuntracked\n").unwrap();

        let report = store.doctor().unwrap();
        assert!(!report.ok);
        let kinds: Vec<&str> = report.issues.iter().map(|i| i.kind.as_str()).collect();
        assert!(kinds.contains(&"missing-file"), "{kinds:?}");
        assert!(kinds.contains(&"untracked-file"), "{kinds:?}");
        assert!(
            report
                .issues
                .iter()
                .filter(|i| i.severity == "error")
                .all(|i| i.kind == "missing-file" || i.kind == "untracked-file"),
            "unexpected errors: {:?}",
            report.issues
        );

        // After a scan, the index reconciles and doctor is happy (modulo
        // vectors-pending on embed builds, and a stray-model-cache warning
        // when the test runner's cwd happens to hold a `.fastembed_cache`).
        store.scan().unwrap();
        let report = store.doctor().unwrap();
        assert!(
            report
                .issues
                .iter()
                .all(|i| i.kind == "vectors-pending" || i.kind == "stray-model-cache"),
            "{:?}",
            report.issues
        );
    }

    #[test]
    fn doctor_reports_model_cache_and_vault_stray() {
        let (_tmp, mut store) = test_store("vault-cache");
        store.create_note("a.md", "# A\n\nbody\n").unwrap();
        std::fs::create_dir(store.vault_root.join(".fastembed_cache")).unwrap();

        let report = store.doctor().unwrap();
        // Effective cache is always reported; an unresolvable home is
        // reported as such (never an empty path with a resolved source).
        assert!(
            ["hf_home", "fastembed_cache_dir", "default", "unresolved"]
                .contains(&report.model_cache.source.as_str()),
            "{:?}",
            report.model_cache
        );
        if report.model_cache.source == "unresolved" {
            assert!(report.model_cache.path.is_empty());
        } else {
            assert!(!report.model_cache.path.is_empty());
        }
        // The planted vault stray warns (never errors) and says deletion
        // is safe.
        let strays: Vec<_> = report
            .issues
            .iter()
            .filter(|i| i.kind == "stray-model-cache" && i.path.contains("vault-cache"))
            .collect();
        assert_eq!(strays.len(), 1, "{:?}", report.issues);
        assert_eq!(strays[0].severity, "warn");
        assert!(
            strays[0].detail.contains("safe to delete"),
            "{}",
            strays[0].detail
        );
        assert!(report.ok, "warnings must not fail doctor");
    }

    #[cfg(windows)]
    fn try_symlink_file(original: &std::path::Path, link: &std::path::Path) -> bool {
        std::os::windows::fs::symlink_file(original, link).is_ok()
    }

    #[cfg(not(windows))]
    fn try_symlink_file(original: &std::path::Path, link: &std::path::Path) -> bool {
        std::os::unix::fs::symlink(original, link).is_ok()
    }

    #[test]
    fn scan_never_follows_symlinks() {
        let outside = tempfile::tempdir().expect("tempdir");
        let secret = outside.path().join("secret.md");
        std::fs::write(&secret, "# Secret\n\nMARKER-never-index-this\n").unwrap();

        let (_tmp, mut store) = test_store("vault-sym");
        let link = store.vault_root.join("link.md");
        if !try_symlink_file(&secret, &link) {
            eprintln!("SKIP: cannot create symlinks (need privilege/developer mode)");
            return;
        }
        // Write the real note directly to disk (not via create_note) so scan
        // is what indexes it: changed == 1 proves the symlink was skipped
        // and only the real note counted.
        std::fs::write(store.vault_root.join("real.md"), "# Real\n\nordinary\n").unwrap();
        let (changed, _) = store.scan().unwrap();
        // The symlink is skipped, not indexed; only the real note counts.
        assert!(store.read_note_by_path("link.md").unwrap().is_none());
        assert!(
            store
                .fts_search("MARKER-never-index-this", 10)
                .unwrap()
                .is_empty()
        );
        assert_eq!(changed, 1);
    }

    #[test]
    fn crud_refuses_symlinked_paths() {
        let outside = tempfile::tempdir().expect("tempdir");
        let secret = outside.path().join("secret.md");
        std::fs::write(&secret, "# Secret\n\nnothing\n").unwrap();

        let (_tmp, mut store) = test_store("vault-sym2");
        store.create_note("v.md", "# V\n\nbody\n").unwrap();
        // Swap the note file for a symlink pointing outside.
        std::fs::remove_file(store.vault_root.join("v.md")).unwrap();
        if !try_symlink_file(&secret, &store.vault_root.join("v.md")) {
            eprintln!("SKIP: cannot create symlinks (need privilege/developer mode)");
            return;
        }
        assert!(store.read_note_by_path("v.md").unwrap().is_none());
        let rev = store
            .conn
            .query_row(
                "SELECT revision_id FROM notes WHERE path = 'v.md'",
                [],
                |r| r.get::<_, String>(0),
            )
            .unwrap();
        assert!(store.update_note("v.md", "x", &rev, None).is_err());
        assert!(store.delete_note("v.md", &rev, true, None).is_err());
        // Doctor flags it distinctly from a plain missing file.
        let report = store.doctor().unwrap();
        assert!(
            report.issues.iter().any(|i| i.kind == "symlink"),
            "{:?}",
            report.issues
        );
        // And a rescan tombstones it (recoverable) instead of indexing the target.
        store.scan().unwrap();
        assert!(store.read_note_by_path("v.md").unwrap().is_none());
        assert!(store.restore_note("v.md").is_ok());
    }

    #[test]
    fn scan_detects_external_delete() {
        let (_tmp, mut store) = test_store("vault4");
        store.create_note("gone.md", "# Gone\n\npoof\n").unwrap();
        store.scan().unwrap();
        std::fs::remove_file(store.vault_root.join("gone.md")).unwrap();
        store.scan().unwrap();
        // Externally deleted: gone from reads, restorable.
        assert!(store.read_note_by_path("gone.md").unwrap().is_none());
        let restored = store.restore_note("gone.md").unwrap();
        assert_eq!(restored.path, "gone.md");
    }

    #[test]
    fn tags_and_aliases_roundtrip() {
        let (_tmp, mut store) = test_store("vault8");
        store
            .create_note(
                "t.md",
                "---\ntags: [rust, notes]\naliases:\n  - Memory\n---\n\n# T\n\nbody\n",
            )
            .unwrap();
        let notes = store.list_notes(10).unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].tags, vec!["notes".to_string(), "rust".to_string()]);
        assert_eq!(notes[0].aliases, vec!["Memory".to_string()]);

        let (note, _) = store.read_note_by_path("t.md").unwrap().unwrap();
        assert_eq!(note.tags.len(), 2);

        // Updating away the front matter clears tags.
        let rev = note.revision_id.to_string();
        store
            .update_note("t.md", "# T\n\nplain\n", &rev, None)
            .unwrap();
        let (note, _) = store.read_note_by_path("t.md").unwrap().unwrap();
        assert!(note.tags.is_empty() && note.aliases.is_empty());
    }

    #[test]
    fn audit_log_and_deleted_listing() {
        let (_tmp, mut store) = test_store("vault9");
        let note = store.create_note("x.md", "# X\n\ny\n").unwrap();
        let rev = note.revision_id.to_string();

        let log = store.audit_log(10, None).unwrap();
        assert!(
            log.iter()
                .any(|e| e.op == "create" && e.note_id == note.id.to_string())
        );
        let creates = store.audit_log(10, Some("create")).unwrap();
        assert!(!creates.is_empty());
        assert!(store.audit_log(10, Some("nope")).unwrap().is_empty());

        store.delete_note("x.md", &rev, true, Some("tidy")).unwrap();
        let dead = store.list_deleted(10).unwrap();
        assert_eq!(dead.len(), 1);
        assert_eq!(dead[0].path, "x.md");
        assert_eq!(dead[0].reason.as_deref(), Some("tidy"));

        store.restore_note("x.md").unwrap();
        assert!(store.list_deleted(10).unwrap().is_empty());
        let log = store.audit_log(100, None).unwrap();
        for op in ["create", "delete", "restore"] {
            assert!(log.iter().any(|e| e.op == op), "missing {op}");
        }
    }

    #[test]
    fn audit_and_list_delta_cursors_filter_changes() {
        let (_tmp, mut store) = test_store("vault-delta");
        let a = store.create_note("a.md", "# A\n\nfirst\n").unwrap();
        let log0 = store.audit_log(10, None).unwrap();
        let first_id = log0[0].id;
        let first_at = log0[0].created_at.clone();
        let a_updated = store.list_notes_sorted(10, NotesSort::Updated).unwrap()[0]
            .updated_at
            .to_rfc3339();
        std::thread::sleep(std::time::Duration::from_millis(10));
        store.create_note("b.md", "# B\n\nsecond\n").unwrap();
        let b = store.read_note_by_path("b.md").unwrap().unwrap().0;
        std::thread::sleep(std::time::Duration::from_millis(10));
        store
            .update_note(
                "a.md",
                "# A\n\nfirst edited\n",
                &a.revision_id.to_string(),
                None,
            )
            .unwrap();

        // after_id is the exact cursor: only entries newer than the first create.
        let newer = store
            .audit_log_filtered(100, None, None, Some(first_id))
            .unwrap();
        assert_eq!(newer.len(), 2, "{newer:?}");
        assert!(newer.iter().all(|e| e.id > first_id));
        assert!(
            newer
                .iter()
                .any(|e| e.op == "create" && e.note_id == b.id.to_string())
        );
        assert!(
            newer
                .iter()
                .any(|e| e.op == "update" && e.note_id == a.id.to_string())
        );

        // Timestamp cursor is strictly after the first create timestamp.
        let since_newer = store
            .audit_log_filtered(100, None, Some(&first_at), None)
            .unwrap();
        assert_eq!(since_newer.len(), 2, "{since_newer:?}");
        // Filters combine (op + after_id).
        let updates = store
            .audit_log_filtered(100, Some("update"), None, Some(first_id))
            .unwrap();
        assert_eq!(updates.len(), 1, "{updates:?}");
        // Date-only cursor normalizes to midnight UTC; future cursor is empty.
        let epoch = normalize_since("2000-01-01").unwrap();
        assert!(
            !store
                .audit_log_filtered(100, None, Some(&epoch), None)
                .unwrap()
                .is_empty()
        );
        let future = normalize_since("2999-01-01").unwrap();
        assert!(
            store
                .audit_log_filtered(100, None, Some(&future), None)
                .unwrap()
                .is_empty()
        );
        assert!(normalize_since("not-a-date").is_err());
        assert_eq!(
            normalize_since("2026-12-30").unwrap(),
            "2026-12-30T00:00:00+00:00"
        );

        // list_notes since: only notes updated after the first snapshot.
        let changed = store
            .list_notes_sorted_since(
                10,
                NotesSort::Updated,
                Some(&normalize_since(&a_updated).unwrap()),
            )
            .unwrap();
        let paths: Vec<&str> = changed.iter().map(|n| n.path.as_str()).collect();
        assert_eq!(paths, vec!["a.md", "b.md"], "{paths:?}");
        assert_eq!(
            store
                .list_notes_sorted_since(10, NotesSort::Path, Some(&epoch))
                .unwrap()
                .len(),
            2
        );
        assert!(
            store
                .list_notes_sorted_since(10, NotesSort::Path, Some(&future))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn list_notes_sorted_updated_returns_newest_first() {
        let (_tmp, mut store) = test_store("vault-sort-updated");
        store.create_note("a.md", "# A\n\nfirst\n").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(15));
        store.create_note("b.md", "# B\n\nsecond\n").unwrap();
        let by_path: Vec<String> = store
            .list_notes_sorted(10, NotesSort::Path)
            .unwrap()
            .into_iter()
            .map(|n| n.path)
            .collect();
        assert_eq!(by_path, vec!["a.md".to_string(), "b.md".to_string()]);
        let by_updated: Vec<String> = store
            .list_notes_sorted(10, NotesSort::Updated)
            .unwrap()
            .into_iter()
            .map(|n| n.path)
            .collect();
        assert_eq!(by_updated, vec!["b.md".to_string(), "a.md".to_string()]);
        assert!(NotesSort::parse(None).unwrap() == NotesSort::Path);
        assert!(NotesSort::parse(Some("updated")).unwrap() == NotesSort::Updated);
        assert!(NotesSort::parse(Some("nope")).is_err());
    }

    #[test]
    fn duplicate_clusters_proposes_without_merging() {
        let (_tmp, mut store) = test_store("vault-duplicates");
        store
            .create_note("a.md", "# Same Title\n\nfirst body here\n")
            .unwrap();
        store
            .create_note("b.md", "# Same Title\n\nsecond body here\n")
            .unwrap();
        store
            .create_note(
                "c.md",
                "# Copy\n\n## Shared\n\nidentical body words here for twin test and more words\n",
            )
            .unwrap();
        store
            .create_note(
                "d.md",
                "# Other\n\n## Shared\n\nidentical body words here for twin test and more words\n",
            )
            .unwrap();
        let clusters = store.duplicate_clusters(20).unwrap();
        // Title twins found; nothing merged or deleted.
        let title = clusters.iter().find(|c| c.kind == "title").unwrap();
        assert!(title.paths.contains(&"a.md".to_string()));
        assert!(title.paths.contains(&"b.md".to_string()));
        // Identical-text twins found.
        assert!(clusters.iter().any(|c| c.kind == "identical-text"
            && c.paths.contains(&"c.md".to_string())
            && c.paths.contains(&"d.md".to_string())));
        assert_eq!(
            store.list_notes_sorted(10, NotesSort::Path).unwrap().len(),
            4
        );
        // Distinct vault: no clusters.
        let (_tmp2, mut store2) = test_store("vault-no-duplicates");
        store2.create_note("x.md", "# X\n\nunique one\n").unwrap();
        store2.create_note("y.md", "# Y\n\nunique two\n").unwrap();
        assert!(store2.duplicate_clusters(20).unwrap().is_empty());
    }

    #[test]
    fn enumeration_cap_warning_thresholds() {
        assert!(enumeration_cap_warning(0).is_none());
        assert!(enumeration_cap_warning(LIST_CAP_WARN_AT - 1).is_none());
        let approaching = enumeration_cap_warning(LIST_CAP_WARN_AT).unwrap();
        assert_eq!(approaching.kind, "enumeration-capped");
        assert_eq!(approaching.severity, "warn");
        assert!(approaching.detail.contains("approaching"));
        let over = enumeration_cap_warning(LIST_CAP + 1).unwrap();
        assert_eq!(over.kind, "enumeration-capped");
        assert_eq!(over.severity, "warn");
        assert!(over.detail.contains("truncates"));
        // At exactly the cap: over (enumeration truncates past it).
        assert!(
            enumeration_cap_warning(LIST_CAP)
                .unwrap()
                .detail
                .contains("truncates")
        );
    }

    #[test]
    fn status_reports_size_and_schema() {
        let (_tmp, mut store) = test_store("vault10");
        store.create_note("s.md", "# S\n\nbody\n").unwrap();
        let st = store.status().unwrap();
        assert!(st.db_size_bytes > 0, "db size: {}", st.db_size_bytes);
        assert_eq!(st.schema_version, crate::store::SCHEMA_VERSION);
    }

    #[test]
    fn supersede_marks_stale_and_doctor_warns() {
        let (_tmp, mut store) = test_store("vault-supersede");
        store.create_note("new.md", "# New\n\ncurrent\n").unwrap();
        store.create_note("old.md", "# Old\n\nstale\n").unwrap();
        // Set via API: front-matter edit through CAS.
        let note = store
            .supersede_note("old.md", "new.md", Some("replaced"))
            .unwrap();
        assert_eq!(note.superseded_by.as_deref(), Some("new.md"));
        assert!(note.is_stale);
        // Read path also surfaces flags.
        let (read, _) = store.read_note_by_path("old.md").unwrap().unwrap();
        assert!(read.is_stale);
        // Search badges stale + conflict hint.
        let shaped = crate::retrieval::shape_results(
            &store,
            store.fts_search("Old New", 10).unwrap(),
            10,
            crate::retrieval::MAX_HITS_PER_NOTE,
        );
        let old_hit = shaped.iter().find(|h| h.path == "old.md").unwrap();
        assert_eq!(old_hit.superseded_by.as_deref(), Some("new.md"));
        assert!(old_hit.is_stale);
        assert!(old_hit.conflict_hint.is_some());
        // Doctor is warn-only.
        let rep = store.doctor().unwrap();
        assert!(rep.ok, "janitor warns must not fail validate: {rep:?}");
        // Small vault: no enumeration-cap warn.
        assert!(
            !rep.issues.iter().any(|i| i.kind == "enumeration-capped"),
            "{rep:?}"
        );
        // Dangling target → warn, not error.
        store.create_note("gone.md", "# Gone\n\nx\n").unwrap();
        store.supersede_note("gone.md", "new.md", None).unwrap();
        // Delete target to dangle (via tombstone path: delete new.md).
        let rev = store
            .read_note_by_path("new.md")
            .unwrap()
            .unwrap()
            .0
            .revision_id
            .to_string();
        store.delete_note("new.md", &rev, true, None).unwrap();
        let rep2 = store.doctor().unwrap();
        assert!(rep2.issues.iter().any(|i| i.kind == "dangling-superseded"));
        assert!(rep2.ok, "dangling is warn-only: {rep2:?}");
        // Un-supersede clears.
        let cleared = store.unsupersede_note("old.md", None).unwrap();
        assert!(!cleared.is_stale && cleared.superseded_by.is_none());
    }

    #[test]
    fn backlinks_are_indexed() {
        let (_tmp, mut store) = test_store("vault5");
        store.create_note("b.md", "# B\n\ntarget\n").unwrap();
        store.create_note("a.md", "# A\n\nsee [B](b.md)\n").unwrap();
        let bl = store.backlinks("b.md").unwrap();
        assert_eq!(bl.len(), 1);
        assert_eq!(bl[0].path, "a.md");
    }

    fn link_dests(store: &Store, src_path: &str) -> Vec<String> {
        store
            .conn
            .prepare(
                "SELECT l.dest_path FROM links l JOIN notes n ON n.id = l.src_note WHERE n.path = ?1 ORDER BY l.dest_path",
            )
            .unwrap()
            .query_map(params![src_path], |r| r.get(0))
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap()
    }

    #[test]
    fn wiki_links_resolve_by_unique_title_and_alias() {
        let (_tmp, mut store) = test_store("vault-wiki-title");
        store
            .create_note(
                "notes/b.md",
                "---\naliases: [Beta Alias]\n---\n\n# Beta Note Long\n",
            )
            .unwrap();
        store
            .create_note(
                "notes/a.md",
                "# A\n\n[[Beta Note Long]] and [[Beta Alias]]\n",
            )
            .unwrap();
        assert_eq!(link_dests(&store, "notes/a.md"), vec!["notes/b.md"]);
    }

    #[test]
    fn ambiguous_wiki_title_is_not_guessed() {
        let (_tmp, mut store) = test_store("vault-wiki-ambiguous");
        store
            .create_note("notes/b1.md", "# Dup Title Long\n")
            .unwrap();
        store
            .create_note("notes/b2.md", "# Dup Title Long\n")
            .unwrap();
        store
            .create_note("notes/a.md", "# A\n\n[[Dup Title Long]]\n")
            .unwrap();
        assert!(link_dests(&store, "notes/a.md").is_empty());
    }

    fn community_map(store: &Store) -> HashMap<String, String> {
        store
            .conn
            .prepare(
                "SELECT n.path, m.community_id FROM community_members m \
                 JOIN notes n ON n.id = m.note_id JOIN communities c ON c.id = m.community_id \
                 WHERE c.partition = 'res1.0' ORDER BY n.path",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap()
    }

    #[test]
    fn communities_are_built_and_ids_are_stable() {
        let (_tmp, mut store) = test_store("vault-communities");
        let clusters = [
            ["notes/a1.md", "notes/a2.md", "notes/a3.md"],
            ["notes/b1.md", "notes/b2.md", "notes/b3.md"],
        ];
        for cluster in clusters {
            for (i, path) in cluster.iter().enumerate() {
                let body = format!(
                    "# Note {i}\n\n[[{}]] [[{}]]\n",
                    cluster[(i + 1) % 3],
                    cluster[(i + 2) % 3]
                );
                store.create_note(path, &body).unwrap();
            }
        }
        store.scan().unwrap();
        assert!(store.community_count().unwrap() > 0);

        let map = community_map(&store);
        assert_eq!(map.len(), 6, "all notes assigned: {map:?}");
        assert_eq!(map["notes/a1.md"], map["notes/a2.md"]);
        assert_eq!(map["notes/a1.md"], map["notes/a3.md"]);
        assert_eq!(map["notes/b1.md"], map["notes/b2.md"]);
        assert_ne!(
            map["notes/a1.md"], map["notes/b1.md"],
            "clusters must not merge"
        );

        store.rebuild().unwrap();
        assert_eq!(community_map(&store), map, "ids stable across rebuild");
    }

    #[test]
    fn link_workflow_accept_cas_and_reject_sidecar() {
        let (_tmp, mut store) = test_store("vault-link-workflow");
        store.create_note("notes/a.md", "# A\n\nbody\n").unwrap();
        store.create_note("notes/b.md", "# B\n\nbody\n").unwrap();

        let p = store
            .propose_link("notes/a.md", "notes/b.md", "same project")
            .unwrap();
        assert!(!p.already_linked && !p.rejected);

        store
            .reject_link("notes/a.md", "notes/b.md", "not related")
            .unwrap();
        assert!(
            store
                .propose_link("notes/a.md", "notes/b.md", "again")
                .unwrap()
                .rejected
        );

        let sidecar = store.vault_root.join(".memor/link-decisions.jsonl");
        assert!(sidecar.exists());
        let before = std::fs::read_to_string(&sidecar).unwrap();
        store.rebuild().unwrap();
        assert_eq!(
            std::fs::read_to_string(&sidecar).unwrap(),
            before,
            "decisions sidecar survives rebuild"
        );

        // Wrong CAS fails without writing; correct expected accepts and writes
        // the managed Related section.
        let rev = store
            .read_note_by_path("notes/a.md")
            .unwrap()
            .unwrap()
            .0
            .revision_id
            .to_string();
        assert!(
            store
                .accept_link("notes/a.md", "notes/b.md", "ok", "deadbeef")
                .is_err()
        );
        let note = store
            .accept_link("notes/a.md", "notes/b.md", "approved", &rev)
            .unwrap();
        assert_eq!(note.path, "notes/a.md");
        let content = store.read_note_text("notes/a.md").unwrap();
        assert!(content.contains("## Related"));
        assert!(content.contains("[[notes/b.md]]"));
        assert!(
            store
                .backlinks("notes/b.md")
                .unwrap()
                .iter()
                .any(|b| b.path == "notes/a.md")
        );
    }

    #[test]
    fn rejected_link_suppresses_derived_edges_after_rebuild() {
        let (_tmp, mut store) = test_store("vault-link-reject-derived");
        store
            .create_note("notes/target.md", "# Distinct Target Title\n")
            .unwrap();
        store
            .create_note(
                "notes/source.md",
                "# Source\n\nWe discuss Distinct Target Title here.\n",
            )
            .unwrap();
        store.rebuild_graph_edges().unwrap();
        assert!(store.graph_edges().unwrap().iter().any(|e| {
            e.layer == "lexical"
                && e.src_path == "notes/source.md"
                && e.dst_path == "notes/target.md"
        }));
        store
            .reject_link("notes/source.md", "notes/target.md", "false positive")
            .unwrap();
        // A rebuild regenerates the derived edge; decisions must re-suppress it.
        store.rebuild_graph_edges().unwrap();
        store.apply_link_decisions().unwrap();
        let status: String = store
            .conn
            .query_row(
                "SELECT status FROM edges WHERE layer = 'lexical' AND \
                 ((src_path = ?1 AND dst_path = ?2) OR (src_path = ?2 AND dst_path = ?1))",
                params!["notes/source.md", "notes/target.md"],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(status, "rejected");
    }

    #[cfg(feature = "embed")]
    #[test]
    fn semantic_edges_build_from_stub_vectors() {
        use crate::embed::StubEmbedder;
        let (_tmp, mut store) = test_store("vault-semantic");
        store
            .create_note("notes/a.md", "# Alpha Long Note\n\nalpha content here\n")
            .unwrap();
        store
            .create_note("notes/b.md", "# Beta Long Note\n\nbeta content here\n")
            .unwrap();
        store
            .create_note("notes/c.md", "# Gamma Long Note\n\ngamma content here\n")
            .unwrap();
        let mut stub = StubEmbedder;
        store.embed_pending(&mut stub, 100).unwrap();
        let n = store.rebuild_semantic_edges().unwrap();
        assert!(n >= 1, "expected semantic edges, got {n}");
        let counts = store.graph_layer_counts().unwrap();
        assert!(
            counts
                .iter()
                .any(|(layer, c)| layer == "semantic" && *c > 0),
            "no semantic rows: {counts:?}"
        );
    }

    #[test]
    fn graph_edges_capture_explicit_lexical_and_ghosts() {
        let (_tmp, mut store) = test_store("vault-graph-edges");
        store
            .create_note("notes/target.md", "# Distinct Target Title\n")
            .unwrap();
        store
            .create_note("notes/source.md", "# Source\n\n[[notes/target.md]]\n")
            .unwrap();
        store
            .create_note(
                "notes/mentioner.md",
                "# Mentioner\n\nWe discuss Distinct Target Title here.\n",
            )
            .unwrap();
        store
            .create_note("notes/ghosty.md", "# Ghosty\n\n[[notes/missing-page.md]]\n")
            .unwrap();
        store.rebuild_graph_edges().unwrap();
        let edges = store.graph_edges().unwrap();

        let explicit = edges.iter().find(|e| {
            e.layer == "explicit"
                && e.src_path == "notes/source.md"
                && e.dst_path == "notes/target.md"
        });
        assert!(explicit.is_some(), "missing explicit edge: {edges:?}");

        let lexical = edges.iter().find(|e| {
            e.layer == "lexical"
                && e.src_path == "notes/mentioner.md"
                && e.dst_path == "notes/target.md"
        });
        assert!(lexical.is_some(), "missing lexical edge: {edges:?}");
        assert!(
            lexical
                .unwrap()
                .evidence
                .iter()
                .any(|ev| ev.start_line == Some(3))
        );

        let ghost = edges.iter().find(|e| {
            e.layer == "explicit"
                && e.dst_note.starts_with("ghost:")
                && e.dst_path == "notes/missing-page.md"
        });
        assert!(ghost.is_some(), "missing ghost edge: {edges:?}");
        assert!(ghost.unwrap().dst_rev.is_none());

        let before = edges.len();
        store.rebuild().unwrap();
        assert_eq!(store.graph_edges().unwrap().len(), before);
    }

    #[test]
    fn scoped_write_through_matches_full_rebuild() {
        let (_tmp, mut store) = test_store("vault-scoped-parity");
        store
            .create_note("notes/alpha.md", "# Alpha Note Long\n\nbody words here\n")
            .unwrap();
        store
            .create_note(
                "notes/beta.md",
                "# Beta Note Long\n\nmentions Alpha Note Long explicitly\n",
            )
            .unwrap();
        let key = |e: &EdgeRecord| {
            (
                e.src_path.clone(),
                e.dst_path.clone(),
                e.layer.clone(),
                e.kind.clone(),
            )
        };
        let scoped = {
            let mut v: Vec<_> = store.graph_edges().unwrap().iter().map(key).collect();
            v.sort();
            v.dedup();
            v
        };
        store.rebuild_graph_edges().unwrap();
        let full = {
            let mut v: Vec<_> = store.graph_edges().unwrap().iter().map(key).collect();
            v.sort();
            v.dedup();
            v
        };
        assert_eq!(
            scoped, full,
            "scoped write-through diverged from full rebuild"
        );

        // Title change: inbound lexical edges follow the new title.
        let note = store
            .read_note_by_path("notes/alpha.md")
            .unwrap()
            .expect("alpha exists")
            .0;
        store
            .update_note(
                "notes/alpha.md",
                "# Gamma Note Long\n\nbody words here\n",
                &note.revision_id.to_string(),
                Some("rename title"),
            )
            .unwrap();
        store.rebuild_graph_edges().unwrap();
        let after = store.graph_edges().unwrap();
        assert!(
            !after
                .iter()
                .any(|e| e.dst_path == "notes/alpha.md" && e.layer == "lexical"),
            "stale lexical edge to the old title survived: {after:?}"
        );
    }

    #[test]
    fn create_writes_through_edges_and_bumps_version() {
        let (_tmp, mut store) = test_store("vault-write-through");
        store
            .create_note("notes/target.md", "# Target\n\nbody words\n")
            .unwrap();
        let v0 = store.graph_version().unwrap();
        store
            .create_note("notes/source.md", "# Source\n\n[[notes/target.md]]\n")
            .unwrap();
        let edges = store.graph_edges().unwrap();
        assert!(
            edges.iter().any(|e| e.layer == "explicit"
                && e.src_path == "notes/source.md"
                && e.dst_path == "notes/target.md"),
            "write-through must resolve the wikilink: {edges:?}"
        );
        assert!(
            store.graph_version().unwrap() > v0,
            "version must bump on create"
        );

        store
            .create_note("notes/other.md", "# Other\n\nmore words here\n")
            .unwrap();
        let note = store
            .read_note_by_path("notes/source.md")
            .unwrap()
            .expect("source exists")
            .0;
        store
            .update_note(
                "notes/source.md",
                "# Source\n\n[[notes/target.md]] and [[notes/other.md]]\n",
                &note.revision_id.to_string(),
                Some("add link"),
            )
            .unwrap();
        let edges = store.graph_edges().unwrap();
        assert!(
            edges
                .iter()
                .any(|e| e.src_path == "notes/source.md" && e.dst_path == "notes/other.md"),
            "update must write through new links: {edges:?}"
        );
    }

    #[test]
    fn explicit_reciprocal_links_keep_both_directions() {
        let (_tmp, mut store) = test_store("vault-graph-directed");
        store
            .create_note("notes/a.md", "# A\n\n[[notes/b.md]]\n")
            .unwrap();
        store
            .create_note("notes/b.md", "# B\n\n[[notes/a.md]]\n")
            .unwrap();
        store.rebuild_graph_edges().unwrap();
        let edges = store.graph_edges().unwrap();
        let fwd = edges
            .iter()
            .filter(|e| {
                e.layer == "explicit" && e.src_path == "notes/a.md" && e.dst_path == "notes/b.md"
            })
            .count();
        let rev = edges
            .iter()
            .filter(|e| {
                e.layer == "explicit" && e.src_path == "notes/b.md" && e.dst_path == "notes/a.md"
            })
            .count();
        assert_eq!((fwd, rev), (1, 1), "reciprocal explicit links: {edges:?}");
    }

    #[test]
    fn scan_relinks_when_title_target_appears_later() {
        let (_tmp, mut store) = test_store("vault-wiki-later");
        store
            .create_note("notes/a.md", "# A\n\n[[Later Note Long]]\n")
            .unwrap();
        assert!(link_dests(&store, "notes/a.md").is_empty());
        store
            .create_note("notes/later.md", "# Later Note Long\n")
            .unwrap();
        store.scan().unwrap();
        assert_eq!(link_dests(&store, "notes/a.md"), vec!["notes/later.md"]);
    }

    #[test]
    fn backlinks_tolerate_legacy_double_prefix() {
        let (_tmp, mut store) = test_store("vault_legacy_links");
        store.create_note("notes/b.md", "# B\n").unwrap();
        store.create_note("notes/a.md", "# A\n").unwrap();
        let a_id: String = store
            .conn
            .query_row("SELECT id FROM notes WHERE path = 'notes/a.md'", [], |r| {
                r.get(0)
            })
            .unwrap();
        store
            .conn
            .execute(
                "INSERT INTO links (src_note, dest_path) VALUES (?1, ?2)",
                params![a_id, "notes/notes/b.md"],
            )
            .unwrap();
        let bl = store.backlinks("notes/b.md").unwrap();
        assert_eq!(bl.len(), 1);
        assert_eq!(bl[0].path, "notes/a.md");
    }

    #[cfg(feature = "embed")]
    #[test]
    fn embed_pending_and_vector_search() {
        use crate::embed::{EmbeddingProvider, StubEmbedder};
        use crate::retrieval::hybrid_search;
        let (_tmp, mut store) = test_store("vault6");
        store
            .create_note("b.md", "# B\n\nthe nightly sync retries three times\n")
            .unwrap();
        store
            .create_note("c.md", "# C\n\nunrelated gardening notes about roses\n")
            .unwrap();
        assert_eq!(store.vec_count().unwrap(), 0);

        let mut stub = StubEmbedder;
        let n = store.embed_pending(&mut stub, 100).unwrap();
        assert!(n >= 2, "embedded {n}");
        assert_eq!(store.vec_count().unwrap(), n);

        // Idempotent: second pass embeds nothing.
        assert_eq!(store.embed_pending(&mut stub, 100).unwrap(), 0);

        // Vector search returns citation-ready hits.
        let qv = stub.embed_query("sync retries").unwrap();
        let vhits = store.vector_search_hits(&qv, 5).unwrap();
        assert!(!vhits.is_empty());
        for h in &vhits {
            assert!(!h.path.is_empty() && !h.snippet.is_empty());
            assert_eq!(h.method, "vector");
        }

        // Hybrid fuses FTS + vectors; exact term still finds its note.
        let fused = hybrid_search(&store, "roses", Some(&mut stub), 5, 2).unwrap();
        assert!(fused.iter().any(|h| h.path == "c.md"));

        // Updating a note drops its stale vectors; re-embed restores count.
        let rev = store
            .read_note_by_path("b.md")
            .unwrap()
            .unwrap()
            .0
            .revision_id
            .to_string();
        store
            .update_note("b.md", "# B\n\nchanged body\n", &rev, None)
            .unwrap();
        assert!(store.vec_count().unwrap() < n);
        let m = store.embed_pending(&mut stub, 100).unwrap();
        assert!(m >= 1);
        assert_eq!(store.vec_count().unwrap(), n);
    }

    #[cfg(feature = "embed")]
    #[test]
    fn embed_all_loops_until_nothing_pending() {
        use crate::embed::StubEmbedder;
        let (_tmp, mut store) = test_store("vault-embed-all");
        // One note with 1100 sections -> 1100 chunks, more than one batch.
        let mut body = String::from("# Big\n\n");
        for i in 0..1100 {
            body.push_str(&format!("## S{i:04}\n\nfiller text {i}\n\n"));
        }
        store.create_note("big.md", &body).unwrap();
        let pending_big = store.vec_pending_count().unwrap();
        assert!(pending_big >= 1100);
        // One call embeds everything across multiple internal batches.
        let mut stub = StubEmbedder;
        let done = store.embed_all(&mut stub, 500, None).unwrap();
        assert_eq!(done, pending_big);
        assert_eq!(store.vec_pending_count().unwrap(), 0);
        assert_eq!(store.vec_count().unwrap(), done);
        // Bounded run: a fresh note embeds at most the budget.
        let mut body2 = String::from("# Big2\n\n");
        for i in 0..100 {
            body2.push_str(&format!("## T{i:04}\n\nfiller text {i}\n\n"));
        }
        store.create_note("big2.md", &body2).unwrap();
        let pending_before = store.vec_pending_count().unwrap();
        assert!(pending_before > 30);
        let done2 = store.embed_all(&mut stub, 500, Some(30)).unwrap();
        assert_eq!(done2, 30);
        assert_eq!(store.vec_pending_count().unwrap(), pending_before - 30);
    }

    // ---- Safety gaps (docs/history/handoff-safety-gaps.md) ----

    /// Hold a RESERVED write lock on `db_path` for `secs`, like a second
    /// memor process mid-write. Separate bare connection: no migrate, no
    /// memor framing. Signals on the channel once the lock is actually
    /// held, so the test cannot race ahead of it.
    fn hold_write_lock(
        db_path: &std::path::Path,
        secs: u64,
    ) -> (std::thread::JoinHandle<()>, std::sync::mpsc::Receiver<()>) {
        let db = db_path.to_path_buf();
        let (tx, rx) = std::sync::mpsc::channel();
        let h = std::thread::spawn(move || {
            let conn = rusqlite::Connection::open(&db).expect("holder open");
            conn.execute("BEGIN IMMEDIATE", []).expect("holder begin");
            tx.send(()).expect("holder signal");
            std::thread::sleep(std::time::Duration::from_secs(secs));
            let _ = conn.execute("ROLLBACK", []);
        });
        (h, rx)
    }

    fn contention_vault(name: &str) -> (tempfile::TempDir, Vault, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join(name);
        let vault = Vault::open(&root).expect("open vault");
        let mut store = Store::open(&vault).expect("open store");
        store.create_note("a.md", "# A\n").unwrap();
        drop(store);
        let db = vault.db_path();
        (dir, vault, db)
    }

    #[test]
    fn busy_timeout_is_thirty_seconds() {
        assert_eq!(BUSY_TIMEOUT, std::time::Duration::from_secs(30));
    }

    #[test]
    fn write_waits_out_short_contention() {
        let (_tmp, vault, db) = contention_vault("contend");
        // 7s exceeds rusqlite's 5s built-in default but fits our budget.
        let (h, held) = hold_write_lock(&db, 7);
        held.recv().expect("lock held");
        let mut store = Store::open(&vault).expect("open store");
        store
            .create_note("b.md", "# B\n")
            .expect("write waits out 7s lock");
        h.join().expect("holder done");
        assert!(store.read_note_by_path("b.md").unwrap().is_some());
    }

    #[test]
    fn long_contention_fails_with_clear_message() {
        let (_tmp, vault, db) = contention_vault("contend-msg");
        let mut store = Store::open(&vault).expect("open store");
        // Same code path as the real timeout, shrunk so the test stays fast.
        store
            .conn
            .busy_timeout(std::time::Duration::from_millis(50))
            .unwrap();
        let (h, held) = hold_write_lock(&db, 5);
        held.recv().expect("lock held");
        let err = store.create_note("b.md", "# B\n").unwrap_err();
        h.join().expect("holder done");
        let msg = format!("{err:#}");
        assert!(msg.contains("database is locked"), "{msg}");
        assert!(
            msg.contains(&vault.root().to_string_lossy().to_string()),
            "{msg}"
        );
        assert!(msg.contains("retry"), "{msg}");
    }

    #[test]
    fn reads_do_not_need_write_lock() {
        let (_tmp, vault, db) = contention_vault("readlock");
        let (h, held) = hold_write_lock(&db, 3);
        held.recv().expect("lock held");
        // Opening on a current schema must skip DDL (no write lock), so a
        // pure read succeeds while another process holds RESERVED.
        let store = Store::open(&vault).expect("open under write lock");
        let st = store.status().expect("read-only status under write lock");
        assert_eq!(st.notes, 1);
        h.join().expect("holder done");
    }

    #[test]
    fn orphan_report_linked_pending_standalone_and_rejected_states() {
        let dir = tempfile::tempdir().expect("tempdir");
        let vault_path = dir.path().join("orphans");
        let vault = Vault::open(&vault_path).expect("open vault");
        let mut store = Store::open(&vault).expect("open store");
        store.create_note("a.md", "# A\n\nalpha body\n").unwrap();
        store.create_note("b.md", "# B\n\nsee [[a.md]]\n").unwrap();
        store.create_note("c.md", "# C\n\nlonely body\n").unwrap();
        store.create_note("d.md", "# D\n\nother lonely\n").unwrap();

        let report = store.orphan_report().unwrap();
        assert_eq!(report.total_notes, 4);
        assert_eq!(report.states.get("linked").copied(), Some(2));
        assert_eq!(report.states.get("pending").copied(), Some(2));
        assert!(
            report
                .notes
                .iter()
                .all(|n| n.path == "c.md" || n.path == "d.md")
        );
        let c = report.notes.iter().find(|n| n.path == "c.md").unwrap();
        assert_eq!(c.state, "pending");
        assert!(
            c.why.contains("await embedding") || c.why.contains("semantic layer stale"),
            "{}",
            c.why
        );

        // Standalone decision persists and overrides pending.
        let d = store.mark_standalone("c.md", "one-off runbook").unwrap();
        assert_eq!(d.reason, "one-off runbook");
        let report2 = store.orphan_report().unwrap();
        let c2 = report2.notes.iter().find(|n| n.path == "c.md").unwrap();
        assert_eq!(c2.state, "standalone");
        assert!(c2.why.contains("one-off runbook"), "{}", c2.why);

        // Rejection decision surfaces on the pair's remaining isolated note.
        store.reject_link("d.md", "a.md", "unrelated").unwrap();
        let report3 = store.orphan_report().unwrap();
        let d3 = report3.notes.iter().find(|n| n.path == "d.md").unwrap();
        assert_eq!(d3.state, "rejected");
        assert!(d3.why.contains("unrelated"), "{}", d3.why);

        // Reopen from disk: the standalone sidecar survives.
        drop(store);
        let vault2 = Vault::open(&vault_path).expect("reopen vault");
        let store2 = Store::open(&vault2).expect("reopen store");
        let report4 = store2.orphan_report().unwrap();
        let c4 = report4.notes.iter().find(|n| n.path == "c.md").unwrap();
        assert_eq!(c4.state, "standalone");
    }

    #[test]
    fn status_and_scan_report_health_fields() {
        let (_tmp, mut store) = test_store("health-fields");
        store.create_note("a.md", "# A\n\nalpha body\n").unwrap();
        store.create_note("b.md", "# B\n\nsee [[a.md]]\n").unwrap();
        let st = store.status().unwrap();
        assert_eq!(st.notes, 2);
        let (quick_notes, quick_chunks) = store.quick_counts().unwrap();
        assert_eq!(quick_notes, st.notes);
        assert_eq!(quick_chunks, st.chunks);
        assert_eq!(st.edges_by_layer.get("explicit").copied(), Some(1));
        assert!(st.chunks_pending >= 1);
        assert!(st.semantic_stale);
        assert!(!st.freshness.reliable_recall);
        assert_eq!(st.freshness.status, "incomplete");
        assert_eq!(st.freshness.chunks_pending, st.chunks_pending);
        assert!(
            st.freshness
                .warning
                .as_deref()
                .unwrap_or("")
                .contains("pending embedding")
        );
        assert!(
            st.summary
                .blockers
                .iter()
                .any(|b| b.contains("pending embedding"))
        );
        assert!(
            st.summary
                .blockers
                .iter()
                .any(|b| b.contains("semantic layer stale"))
        );
        assert_eq!(st.summary.verdict, "needs_processing");
        assert_eq!(st.summary.last_intake_at, None);
        assert_eq!(
            st.orphan_total,
            st.orphan_states.values().sum::<usize>()
                - st.orphan_states.get("linked").copied().unwrap_or(0)
        );
        let quick_fresh = store.freshness().unwrap();
        assert!(!quick_fresh.reliable_recall);
        assert_eq!(quick_fresh.chunks_pending, st.chunks_pending);
        let scan = store.scan_with_excludes(&[], false).unwrap();
        assert!(scan.semantic_stale);
        assert!(scan.chunks_pending >= 1);
    }

    #[test]
    fn intake_lease_is_single_flight_and_releasable() {
        let (_tmp, mut store) = test_store("intake-lease");
        assert!(store.try_acquire_intake_lease("owner-a", 60_000).unwrap());
        assert!(!store.try_acquire_intake_lease("owner-b", 60_000).unwrap());
        let info = store.intake_lease_info(60_000).unwrap().unwrap();
        assert_eq!(info.owner, "owner-a");
        assert!(store.freshness().unwrap().intake_in_progress);
        assert!(store.refresh_intake_lease("owner-a").unwrap());
        assert!(!store.refresh_intake_lease("owner-b").unwrap());
        store.release_intake_lease("owner-a").unwrap();
        assert!(store.intake_lease_info(60_000).unwrap().is_none());
        assert!(!store.freshness().unwrap().intake_in_progress);
        assert!(store.try_acquire_intake_lease("owner-b", 60_000).unwrap());
        // Zero TTL makes the existing lease immediately stale and take-over-able.
        assert!(store.try_acquire_intake_lease("owner-c", 0).unwrap());
        let info = store.intake_lease_info(60_000).unwrap().unwrap();
        assert_eq!(info.owner, "owner-c");
        store.release_intake_lease("owner-c").unwrap();
    }

    #[cfg(feature = "embed")]
    #[test]
    fn bounded_intake_resumes_and_defers_semantic_rebuild_until_complete() {
        use crate::embed::StubEmbedder;
        let (_tmp, mut store) = test_store("bounded-intake");
        let body = (0..10)
            .map(|i| format!("## Section {i}\n\nparagraph {i} unique words token{i}.\n"))
            .collect::<Vec<_>>()
            .join("\n");
        store
            .create_note("a.md", &format!("# A\n\n{body}\n"))
            .unwrap();
        let mut stub = StubEmbedder;
        let first = store
            .intake_bounded(&mut stub, Some(2), None, None)
            .unwrap();
        assert!(!first.completed, "{first:?}");
        assert_eq!(first.embedded_chunks, 2);
        assert!(first.pending_after > 0);
        assert!(first.pending_before > first.pending_after);
        assert_eq!(first.semantic_edges, 0);
        assert!(first.status.last_intake_at.is_none());
        assert!(first.next_action.is_some());
        let second = store.intake_bounded(&mut stub, None, None, None).unwrap();
        assert!(second.completed, "{second:?}");
        assert_eq!(second.pending_after, 0);
        assert!(second.status.freshness.reliable_recall);
        assert!(second.status.last_intake_at.is_some());
        assert!(second.status.summary.blockers.is_empty());
    }

    #[cfg(feature = "embed")]
    #[test]
    fn intake_embeds_reports_no_candidate_for_isolated_note() {
        use crate::embed::StubEmbedder;
        let (_tmp, mut store) = test_store("vault-intake");
        store
            .create_note("a.md", "# A\n\nalpha body only\n")
            .unwrap();
        let mut stub = StubEmbedder;
        let rep = store.intake(&mut stub).unwrap();
        assert!(rep.completed, "{rep:?}");
        assert_eq!(rep.status.chunks_pending, 0);
        assert!(!rep.status.semantic_stale);
        assert!(rep.status.semantic_built_at.is_some());
        assert!(rep.status.last_intake_at.is_some());
        assert!(rep.status.freshness.reliable_recall);
        assert_eq!(rep.status.freshness.status, "fresh");
        assert!(rep.status.freshness.warning.is_none());
        assert_eq!(rep.status.summary.verdict, "ready");
        assert!(rep.status.summary.blockers.is_empty());
        assert_eq!(rep.orphan_states.get("no_candidate").copied(), Some(1));
        assert_eq!(rep.orphan_total, 1);
        let report = store.orphan_report().unwrap();
        let a = report.notes.iter().find(|n| n.path == "a.md").unwrap();
        assert_eq!(a.state, "no_candidate");
        assert!(a.why.contains("processed"), "{}", a.why);
    }

    #[test]
    fn checkpoint_note_renders_structured_fields() {
        let text = crate::store::render_checkpoint_note(
            "2026-12-20",
            Some("slice complete"),
            Some("abc123"),
            Some("main"),
            Some("wire checkpoint"),
            Some("cargo test green"),
            &["follow one".to_string(), "follow two".to_string()],
        );
        assert!(text.contains("# Checkpoint \u{2014} 2026-12-20"));
        assert!(text.contains("- commit: abc123"));
        assert!(text.contains("- branch: main"));
        assert!(text.contains("## Verification\n\ncargo test green"));
        assert!(text.contains("- follow one\n- follow two"));
    }

    #[test]
    fn citation_edges_basename_decision_id_and_ambiguity() {
        let (_tmp, mut store) = test_store("citation-tier");
        store
            .create_note(
                "docs/decisions/register.md",
                "# Register\n\n## D-127 — Pack decision\n\nbody\n",
            )
            .unwrap();
        store
            .create_note(
                "docs/2026-12-14-unique-target-note.md",
                "# Unique target\n\nbody\n",
            )
            .unwrap();
        store
            .create_note(
                "notes/source.md",
                "# Source\n\nSee `docs/2026-12-14-unique-target-note.md` and D-127.\n\n## D-200 — Candidate A\n\ntext\n",
            )
            .unwrap();
        store
            .create_note(
                "notes/other.md",
                "# Other\n\n## D-200 — Candidate B\n\ntext\n",
            )
            .unwrap();
        store
            .create_note(
                "notes/fenced.md",
                "# Fenced\n\n```\ndocs/2026-12-14-unique-target-note.md\n```\n",
            )
            .unwrap();
        store.scan_with_excludes(&[], false).unwrap();
        let edges = store.graph_edges().unwrap();
        let cit: Vec<_> = edges.iter().filter(|e| e.layer == "citation").collect();
        assert!(
            cit.iter().any(|e| {
                e.src_path == "notes/source.md"
                    && e.dst_path == "docs/2026-12-14-unique-target-note.md"
                    && e.kind == "cites"
                    && e.method == "basename-citation"
                    && !e.evidence.is_empty()
            }),
            "{cit:?}"
        );
        assert!(
            cit.iter().any(|e| {
                e.src_path == "notes/source.md"
                    && e.dst_path == "docs/decisions/register.md"
                    && e.method == "decision-id-citation"
            }),
            "{cit:?}"
        );
        // Ambiguous D-200 (two definition sites, neither a decision path) creates no edge.
        assert!(
            cit.iter()
                .all(|e| !(e.src_path == "notes/source.md" && e.dst_path == "notes/other.md")),
            "{cit:?}"
        );
        // Fenced code block mention is ignored.
        assert!(
            cit.iter().all(|e| e.src_path != "notes/fenced.md"),
            "{cit:?}"
        );
        // Rejection of a citation edge survives a rebuild (D7 sidecar).
        store
            .reject_link(
                "notes/source.md",
                "docs/2026-12-14-unique-target-note.md",
                "not a real relation",
            )
            .unwrap();
        store.scan_with_excludes(&[], false).unwrap();
        let after = store.graph_edges().unwrap();
        let rej = after
            .iter()
            .find(|e| {
                e.layer == "citation"
                    && e.src_path == "notes/source.md"
                    && e.dst_path == "docs/2026-12-14-unique-target-note.md"
            })
            .expect("rejected citation edge row remains for audit");
        assert_eq!(rej.status, "rejected");
    }
}
