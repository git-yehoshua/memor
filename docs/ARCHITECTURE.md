# memor architecture

## Hardening notes (phase 4)

- Note file IO runs through a `cap-std` directory capability; the internal
  DB uses absolute paths but is unreachable via vault-relative APIs.
- Only regular files are indexed, read, or mutated. Symlinks/junctions/
  reparse points are refused at resolve time, skipped by scan, and reported
  by `doctor` (`symlink`); a replaced note is tombstoned, never followed.
- `memor serve` + `memor watch` compose on one vault (WAL concurrency).
- Read-only mode (`memor mcp --read-only`, `memor serve --read-only`):
  enforced server-side in `MemorService` (`read_only` flag). The 8
  note-mutating tools (`create/update/move/delete/restore/supersede_note`,
  `accept_link`, `reject_link`; see `MUTATING_TOOLS` in `src/mcp.rs`) are
  removed from `tools/list` (and `get_tool` returns `None`) and direct
  `tools/call` fails with a structured `-32602` error. Derived-index sync
  (`scan_vault`, `intake_vault`) and `checkpoint` stay available;
  `checkpoint` is the single sanctioned structured, CAS-guarded checkpoint
  note write path (arbitrary create/update/delete tools stay hidden). Both
  transports share the same `MemorService`
  (`stdio` via `serve()`, HTTP via `StreamableHttpService` template
  clone), so one flag covers both. OpenCode/harness `tools` maps remain
  useful as a second layer (defense in depth) but are not the enforcement
  point.

```text
Markdown files (canonical)
    ↓  walkdir scan, sha256 compare
Parse headings + structure (pulldown-cmark)
    ↓  heading-aware chunks + line/byte provenance
SQLite catalog + FTS5 (rusqlite bundled)
    ↓  (embed feature: fastembed BGE-small → sqlite-vec)
Query → FTS5 (+ vectors) → RRF fuse → dedupe → bounded evidence + citations
    ↓
Agent generates the final answer (server never hides sources)
```

## Crate map (single crate, module boundaries)

- `vault` — path confinement; agent operates inside vault only.
- `model` — Note (UUID identity), Revision (CAS), Tombstone, Chunk.
- `markdown` — parse + chunk; code blocks/tables never split mid-block.
- `store` — SQLite: notes/revisions/tombstones/chunks + `chunks_fts`.
- `embed` — `EmbeddingProvider` trait; stub by default, fastembed behind `embed`.
- `retrieval` — RRF fusion, bounded snippets.
- `mcp` — `rmcp` 3.x stdio server; domain stays independent of SDK.
- `main` — `memor` CLI: init/scan/status/search/read/rebuild/validate/mcp.

## Milestones

1. **RAG core** (done): scan, chunk, FTS5, local BGE-small embeddings
   (`--features embed`), sqlite-vec storage, hybrid RRF retrieval, CLI
   search/read/status/embed, MCP stdio search/read/status.
2. **Safe CRUD** (done): UUID identity, revisions, CAS updates, tombstones,
   trash-parked deletes, restore, external create/update/delete reconciliation,
   audit log, backlinks, path validation, conflict responses.
3. **Maintenance** (done): `notify` + debouncer watcher (`memor watch`)
   with rescan-on-uncertainty, warm-embedder incremental embedding
   (`--embed`), stale-index diagnostics (`memor doctor`), rebuild.
4. **Quality**: evaluate before adding — chunking, expansion, weighting,
   rerank, model/hybrid tuning. Two batteries in `eval/` (§14): hybrid 34/34
   on 42 questions; score-floor and rerank ruled out by measurement (no
   static threshold separates junk from evidence; ranking works).
5. **Service/dist**: localhost Streamable HTTP service (done: `memor serve`,
   warm model via dedicated embedder thread, session reuse, loopback-only +
   Origin/token/body-limit guards, `eval/http-smoke.ps1`). Native release
   artifacts (`cargo-dist`, installers) deferred until the CLI stabilizes.
6. **Enterprise**: only on real multi-user demand.

## Derived-data rule

`vault/.memor/memor.db` (SQLite + FTS + vectors) is rebuildable:
`memor rebuild` regenerates only derived data (chunks, FTS, links, tags,
aliases, vectors). It preserves note IDs, revisions, tombstones, audit
history, and trash, and snapshots the DB to `.memor/backups/` first
(last 3 kept; snapshots are local, not a backup — copy `memor.db`
elsewhere for a real backup).
