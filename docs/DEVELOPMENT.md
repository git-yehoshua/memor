# Development

Relocated developer detail for `memor` (CLI: `brain`). Human overview lives in `README.md`.

## Build matrix

- Default build: `cargo build -p memor --bin brain` — keyword search (FTS5), offline, no model download.
- Embed build: `cargo build --features embed --bin brain` — adds local semantic vectors
  (`BGE-small-en-v1.5` via `fastembed`, stored with `sqlite-vec`). First `embed` downloads
  the ~40 MB model once, then works offline. Point `FASTEMBED_CACHE_DIR` at a workspace
  path (CI caches it per OS) so parallel processes share one download.
- OS: developed and hand-tested on Windows. Linux and macOS compile in CI
  (Windows required, others advisory — see `docs/ci.md`).
- Toolchain: stable Rust (see `rust-toolchain.toml`), minimum `1.85` (see `Cargo.toml`).

## Feature flags

| Flag | Effect |
|---|---|
| (default) | FTS5 keyword search, stub embedder, no model download |
| `embed` | `fastembed` + `sqlite-vec` + `zerocopy`: real vectors, hybrid RRF fusion |

`search --mode fts|vector|hybrid` compares modes. `vector` needs the embed build plus
an embedded vault (`brain embed`); without vectors, `hybrid` degrades to FTS-only.

## Test commands

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo test --locked --features embed
```

## Smoke scripts and eval gate

All scripts run from the repo root with `pwsh` (Windows PowerShell 5.1 or pwsh 7),
resolve the repo from their own location, pick `brain` vs `brain.exe` automatically,
and use ephemeral free ports unless `$env:MEMOR_SMOKE_PORT` sets a base port.

- `eval/mcp-smoke.ps1` — real JSON-RPC client over stdio: initialize, `tools/list`,
  `search` + `status` calls, then the same in `--read-only` (8 tools, mutators rejected).
- `eval/http-smoke.ps1` — `brain serve` over local HTTP: boot, initialize handshake,
  warm `search`, evil-Origin rejection, non-loopback bind refusal, read-only instance,
  token-auth instance.
- `eval/run.ps1 [-Vault eval/vault] [-Limit 5]` — 42-question regression battery
  (FTS vs vector vs hybrid), writes `eval/results.json`. CI gates on hybrid:
  all 34 answerable questions must rank the expected note in the top 5.

Only the committed fixture vault (`eval/vault`) is used. No real notes, no secrets,
no network beyond the model download and dependency fetch.

## Persistent service (warm model)

Per-call CLI/MCP-stdio loads the embedding model every time (~350 ms).
`brain serve` keeps one shared process with the model and index warm (~90 ms searches):

```sh
cargo run -p memor --bin brain -- --vault ./vault serve
# serving MCP at http://127.0.0.1:8931/mcp
```

Loopback-only by default (non-loopback needs `--allow-remote` plus `--token`),
Origin-header validation, optional bearer token, 1 MiB request cap, bounded outputs.

## CLI reference

```text
brain init
brain scan
brain status
brain search "query" [--limit 10] [--mode fts|vector|hybrid]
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
brain embed [--limit 1000]             # embed build only
brain watch [--embed]                 # auto-rescan on save (Ctrl-C to stop)
brain serve [--port 8931]             # persistent localhost MCP service
brain doctor                          # deep consistency check
brain rebuild
brain validate
brain mcp [--read-only]
```

`brain serve` and `brain mcp` accept `--read-only`: the 5 mutating tools are hidden
from `tools/list` and direct calls fail with a structured error.

## MCP tools (stdio and HTTP)

```text
initialize_vault, scan_vault, status, list_notes, read_note, read_section,
search, get_backlinks, create_note, update_note, move_note, delete_note,
restore_note
```

Results carry citations: note ID, relative path, title, heading path, line range,
chunk ID, method, score, snippet, hash, revision. See `docs/opencode.md` for wiring.

## Crate map

```text
src/
  lib.rs        crate root
  vault.rs      path confinement (vault-relative only)
  model.rs      Note (UUID identity) / Revision (CAS) / Tombstone / Chunk + sha256
  markdown.rs   heading-aware parse + chunk
  store.rs      rusqlite catalog + FTS5, scan/rebuild/status (+ sqlite-vec w/ embed)
  embed.rs      EmbeddingProvider (stub default; fastembed behind `embed`)
  retrieval.rs  RRF fusion + bounded snippets
  mcp.rs        rmcp 3.x stdio server
  service.rs    Streamable HTTP service (brain serve)
  watch.rs      notify + debouncer watcher (brain watch)
  main.rs       `brain` CLI
eval/           42-question regression set + fixture vault + smoke scripts
docs/           status, architecture, wiring, CI
```

## Security posture

- Vault-root confinement; rejects absolute paths, `..`, drive/UNC, reserved names.
- All note file IO goes through a `cap-std` directory capability.
- Symlinks, junctions, and reparse points are never indexed or followed.
- Front-matter `tags:`/`aliases:` (Obsidian-compatible) indexed and surfaced.
- Revision checks on mutation; tombstones + restore; external-edit detection.
- Audit log readable via `brain audit`; deleted notes listed via `brain list --deleted`.
- Bounded reads/results; no arbitrary SQL/shell; Markdown treated as untrusted.
