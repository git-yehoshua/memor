# memor

Local-first Markdown second brain for AI agents.

Markdown files are the **canonical source of truth**. SQLite catalogs, FTS5
indexes, embeddings, and vector indexes are derived and rebuildable.

- Vault scanning + heading-aware chunking (`pulldown-cmark`)
- SQLite catalog + FTS5/BM25 keyword search (`rusqlite` bundled)
- Local embeddings (`fastembed` + `BGE-small-en-v1.5`) behind `embed` feature
- Vector search (`sqlite-vec`) + Reciprocal Rank Fusion hybrid retrieval
- MCP server over stdio (`rmcp` 3.x), CLI `brain` for setup/diagnostics
- No cloud, no note-content telemetry by default

See `second-brain-final-design-decisions.md` (project plan, in Downloads) and
`docs/ARCHITECTURE.md` for the staged milestones.

## Quickstart (Windows / Linux / macOS)

```powershell
# 1. Build
cargo build -p memor --bin brain

# 2. Init a vault and index it
.\target\debug\brain.exe --vault .\vault init
.\target\debug\brain.exe --vault .\vault status

# 3. Search / read without an LLM
.\target\debug\brain.exe --vault .\vault search "exact error message" --limit 10
.\target\debug\brain.exe --vault .\vault read notes/hello.md

# 4. Run the MCP server (stdio — launched by OpenCode / Codex)
.\target\debug\brain.exe --vault .\vault mcp
```

With embeddings (hybrid FTS5 + vector search):

```powershell
cargo build --features embed --bin brain
.\target\debug\brain.exe --vault .\vault embed     # downloads BGE-small once, caches locally
.\target\debug\brain.exe --vault .\vault search "how does nightly sync retry" --limit 10
```

`search` (CLI + MCP) automatically fuses FTS5 and vector results with RRF
when vectors exist, and degrades to FTS5-only otherwise.

## Persistent service (Streamable HTTP, warm model)

Per-call CLI/MCP-stdio loads the embedding model every time (~350 ms).
For repeated agent sessions, run one shared process that keeps the model
and index warm (~90 ms searches):

```powershell
.\target\debug\brain.exe --vault .\vault serve
# serving MCP at http://127.0.0.1:8931/mcp
```

Security posture: loopback-only bind by default (non-loopback needs
`--allow-remote` **plus** `--token`), Origin-header validation
(DNS-rebinding protection), optional bearer token, 1 MiB request cap,
bounded tool outputs. `stdio` (`brain mcp`) remains available.

## CLI

```text
brain init
brain scan
brain status
brain search "query"
brain read <path>
brain read-section <path> <heading>
brain list [--deleted]
brain backlinks <path>
brain audit [--op create]
brain create <path> --content "..."   # or pipe stdin
brain update <path> --expected <rev|sha256> --content "..."
brain move <from> <to>
brain delete <path> --expected <rev|sha256> --confirm
brain restore <path>
brain embed                               # embed unembedded chunks (embed build)
brain watch [--embed]                     # auto-rescan on file changes (Ctrl-C to stop)
brain serve [--port 8931]                 # persistent localhost MCP service
brain doctor                              # deep consistency check (files/catalog/FTS/vectors/trash)
brain rebuild
brain validate
brain mcp
```

## MCP tools (stdio)

```text
initialize_vault, scan_vault, status, list_notes, read_note, read_section,
search, get_backlinks, create_note, update_note, move_note, delete_note,
restore_note
```

Results are bounded and carry citations: note ID, relative path, title,
heading path, line range, chunk ID, method, score, snippet, hash, revision.

See `docs/opencode.md` for wiring memor into OpenCode (Notes/Coding
agent split per §10).

## Layout

```text
src/
  lib.rs        crate root
  vault.rs      path confinement (vault-relative only)
  model.rs      Note / Revision / Tombstone / Chunk + sha256
  markdown.rs   heading-aware parse + chunk
  store.rs      rusqlite catalog + FTS5, scan/rebuild/status
  embed.rs      EmbeddingProvider (stub; fastembed behind `embed`)
  retrieval.rs  RRF fusion + bounded snippets
  mcp.rs        rmcp 3.x stdio server
  main.rs       `brain` CLI
eval/           30-question regression set (skeleton)
docs/           architecture + milestones
```

## Security

- Vault-root confinement; rejects absolute paths, `..`, drive/UNC, reserved names
- All note file IO goes through a `cap-std` directory capability
- Symlinks, junctions, and reparse points are never indexed or followed
- Front-matter `tags:`/`aliases:` (Obsidian-compatible) indexed and surfaced
- Revision checks on mutation; tombstones + restore; external-edit detection
- Audit log readable via `brain audit`; deleted notes listed via `brain list --deleted`
- Bounded reads/results; no arbitrary SQL/shell; Markdown treated as untrusted
