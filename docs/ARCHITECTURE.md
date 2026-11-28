# memor architecture (Milestone 1 scaffold)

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
- `main` — `brain` CLI: init/scan/status/search/read/rebuild/validate/mcp.

## Milestones

1. **RAG core** (this scaffold): scan, chunk, FTS5, CLI search/read/status, MCP stdio search/read/status.
2. **Safe CRUD**: UUID identity, revisions, CAS updates, tombstones, external-edit reconciliation, path validation.
3. **Maintenance**: `notify` watcher + debouncer, incremental embedding updates, stale-index diagnostics, rebuild.
4. **Quality**: evaluate before adding — chunking, expansion, weighting, rerank, model/hybrid tuning.
5. **Service/dist**: localhost streamable HTTP, warm model, `cargo-dist` artifacts.
6. **Enterprise**: only on real multi-user demand.

## Derived-data rule

`vault/.memor/memor.db` (SQLite + FTS + vectors) is rebuildable:
`brain rebuild` rescans Markdown and reconstructs everything.
