# Development

Relocated developer detail for `memor` (CLI: `memor`). Human overview lives in `README.md`.

## Build matrix

- Default build: `cargo build -p memor --bin memor` — keyword search (FTS5), offline, no model download.
- Embed build: `cargo build --features embed --bin memor` — adds local semantic vectors
  (`BGE-small-en-v1.5` via `fastembed`, stored with `sqlite-vec`). First `embed` downloads
  the model once (~40 MB download / ~64 MB on disk), then works offline. The cache
  defaults to a stable per-user folder (`%USERPROFILE%\.cache\fastembed` on Windows,
  `$HOME/.cache/fastembed` elsewhere); `FASTEMBED_CACHE_DIR` is an optional override
  (CI points it at a workspace path and caches it per OS).
- OS: developed and hand-tested on Windows. Linux and macOS compile in CI
  (Windows required, others advisory — see `docs/ci.md`).
- Toolchain: stable Rust (see `rust-toolchain.toml`), minimum `1.85` (see `Cargo.toml`).

## Feature flags

| Flag | Effect |
|---|---|
| (default) | FTS5 keyword search, stub embedder, no model download |
| `embed` | `fastembed` + `sqlite-vec` + `zerocopy`: real vectors, hybrid RRF fusion |

`search --mode fts|vector|hybrid` compares modes. `vector` needs the embed build plus
an embedded vault (`memor embed`); without vectors, `hybrid` degrades to FTS-only.

## Test commands

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo test --locked --features embed
```

## Verification checklist

```powershell
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --locked --features embed
.\target\debug\memor.exe --help
.\target\debug\memor.exe mcp --help
.\target\debug\memor.exe serve --help
.\target\debug\memor.exe --vault eval/vault scan
.\target\debug\memor.exe --vault eval/vault embed
powershell -NoProfile -ExecutionPolicy Bypass -File ./eval/mcp-smoke.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File ./eval/http-smoke.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File ./eval/run.ps1 -Vault eval/vault
powershell -NoProfile -ExecutionPolicy Bypass -File ./eval/meta-run.ps1 -Vault eval/vault
cargo install --path . --features embed --locked
& "$env:USERPROFILE\.cargo\bin\memor.exe" --version
opencode mcp list
opencode debug agent build
```

## Smoke scripts and eval gate

All scripts run from the repo root with `pwsh` (Windows PowerShell 5.1 or pwsh 7),
resolve the repo from their own location, pick `memor` vs `memor.exe` automatically,
and use ephemeral free ports unless `$env:MEMOR_SMOKE_PORT` sets a base port.

- `eval/mcp-smoke.ps1` — real JSON-RPC client over stdio: initialize, `tools/list`,
  `search` + `status` calls, then the same in `--read-only` (14 tools, 8
  direct note-mutators hidden; `intake_vault`/`checkpoint` kept).
- `eval/http-smoke.ps1` — `memor serve` over local HTTP: boot, initialize handshake,
  warm `search`, evil-Origin rejection, non-loopback bind refusal, read-only instance,
  token-auth instance.
- `eval/run.ps1 [-Vault eval/vault] [-Limit 5]` — 42-question regression battery
  (FTS vs vector vs hybrid), writes `eval/results.json`. CI gates on hybrid:
  all 34 answerable questions must rank the expected note in the top 5.

Only the committed fixture vault (`eval/vault`) is used. No real notes, no secrets,
no network beyond the model download and dependency fetch.

## Persistent service (warm model)

Per-call CLI/MCP-stdio loads the embedding model every time (~350 ms).
`memor serve` keeps one shared process with the model and index warm (~90 ms searches):

```sh
cargo run -p memor --bin memor -- --vault ./vault serve
# serving MCP at http://127.0.0.1:8931/mcp + UI at http://127.0.0.1:8931/
```

Loopback-only by default (non-loopback needs `--allow-remote` plus `--token`),
Origin-header validation, optional bearer token, 1 MiB request cap, bounded outputs.
The UI is read-only and reuses the same `Store` calls as the CLI; JSON at
`/api/search`, `/api/read`, `/api/read-section`, `/api/list`,
`/api/backlinks`, `/api/audit`, `/api/status`, `/api/graph`. It is a single
dependency-free `src/ui.html`: left sidebar (Graph/Notes/Audit/Health),
centered search with a suggestion dropdown (`Ctrl K` or `/`), a right
overlay drawer (Evidence, Note, Links, Info), and a dark SVG + CSS graph
stage. `/api/graph` computes a deterministic Fruchterman–Reingold layout in
Rust from the note/link structure (sorted by note id, cached by a structure
hash), so positions are stable across reloads and resizes; link curves are
seeded per note pair. Graph filters: click a sidebar folder to restrict the
graph, and toggle Orphans/Stale/Conflicts in the stage head; filters combine
with the search scope. No canvas/WebGL. Accessibility: drawer tabs are a
`tablist` with arrow-key navigation and one selected tab, the drawer traps
Tab and restores focus on close, and graph nodes use a single roving tab
stop navigable with arrow keys / Home / End. Editing stays in the CLI /
guarded MCP tools.

## CLI reference

```text
memor init
memor scan
memor status
memor search "query" [--limit 10] [--mode fts|vector|hybrid] [--per-note 2]
memor read <path>
memor read-section <path> <heading>
memor list [--deleted] [--sort path|updated] [--fields path,title,updated_at] [--limit N, max 1000]
memor backlinks <path>
memor audit [--op create] [--limit 100]
memor create <path> --content "..."   # or pipe stdin
memor update <path> --expected <rev|sha256> --content "..."
memor move <from> <to>
memor delete <path> --expected <rev|sha256> --confirm
memor restore <path>
memor supersede <old> --to <new> [--reason ...]   # janitor: file-canonical
memor unsupersede <path> [--reason ...]
memor duplicates [--limit 20]             # janitor: merge/dedupe candidates (read-only)
memor embed [--limit 1000]             # embed build only
memor checkpoint [--path <md>] [--commit H --branch B --verification V --follow-up F]  # scan + intake + verified status; optional checkpoint note
memor watch                            # auto-rescan + auto-embed on save in embed builds (Ctrl-C to stop)
memor serve [--port 8931]             # persistent localhost MCP service + read-only web UI at /
memor serve --end                     # stop every running `memor serve` process (any port); no vault needed
memor doctor                          # deep consistency check
memor rebuild
memor validate
memor mcp [--read-only]
memor instructions                    # paste-ready agent guidance (no vault needed)
```

`rebuild` regenerates chunks, FTS, tags/aliases, the `links` index, and the
derived graph layer for every live note (so it repairs stale rows left by
older indexers), while preserving note IDs, revisions, and vectors for
unchanged notes. A build without the `embed` feature skips vector maintenance
instead of failing.

### Graph layer (derived, schema v3)

- `[[Note Title]]` resolves through a unique title/alias index (exact path →
  `path.md` → title/alias); ambiguous terms are skipped, never guessed. Scans
  re-resolve every note's links after the full note set is known.
- `edges` + `edge_evidence` hold provenance: layer (`explicit`/`lexical`/
  `semantic`), kind, method, weight/confidence, both endpoint revisions, and
  mention/evidence spans. Unresolved `.md` targets become ghost nodes.
- Semantic (embed builds): chunk-level kNN over stored vectors, aggregated to
  note pairs. Heading-only/front-matter stub chunks are dropped when a note has
  prose, high-DF boilerplate headings are downweighted, near-duplicates are
  separated as `overlap` (so they do not starve topical neighbours), and the
  rest are ranked by multi-chunk CSLS: strong = mutual top-5 above a margin,
  weak = near-reciprocal top-3/7 above a smaller margin. The best chunk pair is
  stored as evidence; the model id is in `method` (`semantic-knn:<model>`).
  Calibrated on `eval/graph-pairs.json` (including adversarial negatives):
  precision 1.00 / recall 0.40 vs lexical-only 0.00.
- `memor graph build` recomputes explicit/lexical (and semantic when built
  with `--features embed` and vectors exist); `memor graph status` prints
  per-layer counts. `scan`/`rebuild` recompute the non-semantic layer
  wholesale; `rebuild` also rebuilds semantic when vectors are present.
  `/api/graph` reads it and returns ghost nodes plus
  `layer`/`kind`/`weight`/`confidence`/`method` per edge and each node's
  res1.0 community. Layout is per-component (weighted springs, shelf-packed,
  ghost-tethered) and deterministic; the UI labels Auto/Off/All are
  collision-culled at constant screen size, with layer toggles, Ego focus,
  Fit/zoom HUD, and camera easing in the stage corner.
- Communities (schema v4): `rune-leiden` (MIT, zero deps, seeded/deterministic,
  guaranteed-connected) over the weighted union of layers (explicit 3,
  lexical 1, semantic 0.5×confidence) at resolutions 0.5/1.0/1.5. Stable ids
  are matched to the previous partition by member overlap; labels are a
  distinguishing title term plus the most central note's title. `graph status`
  prints the community row count.
- Community crate spike (design §7 gate, `tests/community_spike.rs`): 10k
  nodes / 12.1k edges — deterministic, every community connected, planted
  purity 1.000, 142 ms in a debug build.

### Link approval (propose → accept / reject)

- `memor link propose|accept|reject` (MCP: `propose_link`, `accept_link`,
  `reject_link`; accept/reject are mutators and hidden in `--read-only`).
- `accept` appends `- [[path]] — reason` to a managed `## Related` section
  through the CAS update path (requires the current revision/hash).
- `reject` appends to `.memor/link-decisions.jsonl` (D7, append-only). Rebuild
  re-imports it: explicit links in notes always win; derived lexical/semantic
  edges for rejected pairs are marked suppressed.
- The sidecar must not be git-ignored. If `.memor/` is ignored, add
  `!.memor/link-decisions.jsonl` to the vault's `.gitignore`.

Enumeration caps at 1000 (`--limit` clamps): past it, `list` silently
truncates — `doctor` warns approaching (800+) and at/over the cap
(`enumeration-capped`, warn-only). Recency (`--sort updated --limit 1`),
timeline (`audit`), and search stay bounded by design.

`memor serve` and `memor mcp` accept `--read-only`: the 8 direct note-mutating
tools are hidden from `tools/list` and direct calls fail with a structured error.
Derived-index sync (`scan_vault`, `intake_vault`) and `memor_checkpoint` stay
available; `checkpoint` is the sanctioned structured, CAS-guarded checkpoint
note path.

## MCP tools (stdio and HTTP)

```text
initialize_vault, scan_vault, intake_vault, checkpoint, status, list_notes,
list_orphans, audit_log, get_context, read_note, read_section, search,
get_backlinks, propose_link, create_note, update_note, move_note, delete_note,
restore_note, supersede_note, accept_link, reject_link
```

`checkpoint` runs scan + bounded intake + status and fails if embeddings are
pending or the semantic layer is stale; optionally pass `path`/`commit`/`branch`/
`verification`/`follow_ups` to create or update the checkpoint note in one step
(required CAS `expected` when updating; available in `--read-only` as the
sanctioned structured note path). MCP `intake_vault` and `checkpoint` are
bounded (default 128 chunks / 10 s per call; `max_chunks` / `time_budget_ms`,
0 = unlimited) and single-flight across processes via a vault lease: partial
progress is saved, semantic edges/communities rebuild only when all chunks are
embedded, and `already_running:true` tells agents to wait/check status instead
of spawning duplicate workers. HTTP `serve` keeps one warm model shared by
searches and intake; stdio stays cold between calls so idle sessions do not hold
a model copy (bounded calls keep each call's load/latency predictable). CLI
`memor intake` and `memor checkpoint` remain unbounded but respect the same lease.
`search` returns `{freshness, hits}` (reliable_recall, pending count,
semantic_stale, last_intake_at, warning/next_action); `get_context` carries the
same freshness object; `status` leads with `summary` blockers + freshness.

`audit_log` is the timeline companion to `list_notes sort=updated` (retro #1);
default limit 20. `list_notes` default limit 20 with compact rows
(path,title,updated_at,is_stale) unless `fields=` is given; `fields="*"` returns
full Note objects; `sort=path|updated`. Delta cursors (token decision D1-A):
both accept `since` (RFC3339 or YYYY-MM-DD, UTC; strictly after) and
`audit_log` also accepts `after_id` (exact monotonic audit id); filters combine
with `op`. Save the newest `id`/timestamp in the session/checkpoint note as the
next cursor (`memor audit --since/--after-id`, `memor list --since` mirror the
MCP params).

Token-lean MCP reads (2026-12-30 audit): MCP `search`/`get_context` hits are
compact by default (path, title, heading path, line range, snippet, updated_at,
stale flags, backlink_count, more_in_note, also_in, conflict_hint when present);
`provenance=true` adds note ID, chunk ID, content hash, revision ID, method,
score, sources. Full `Hit` records remain the CLI shape. MCP JSON responses are
compact (no pretty indent). `get_context` expands only stale/superseded notes to
a 600-char head; multi-note matches are normal retrieval, not conflicts.
`standing_rules` text is opt-in (`include_rules=true`, ~700 tokens; default
false), and `include_recent=false`/`include_audit=false` lean out repeat calls
(3 recent notes + 3 audit entries by default). `conflict_hint` is set only for
stale hits (naming the supersede target) or a decision record ranked below a
non-decision top hit (top hit only). `read_note` defaults to 8000 chars (max
100000); prefer `read_section`. `tools/list` advertises a 5-minute cache TTL
for cache-capable MCP clients. Shaping is post-processing only: candidates are over-fetched
(limit x 5), then byte-identical chunks collapse into one hit (`also_in` lists
the folded paths) and each note keeps at most `--per-note` hits (default 2,
0 = unlimited; surplus counted in `more_in_note`, a lower bound from the
candidate pool). See `docs/opencode.md` for wiring.

## Crate map

```text
src/
  lib.rs        crate root
  vault.rs      path confinement (vault-relative only)
  model.rs      Note (UUID identity) / Revision (CAS) / Tombstone / Chunk + sha256
  markdown.rs      heading-aware parse + chunk (paragraph split treats
                   CRLF like LF; chunk text keeps the file's own endings)
  store.rs      rusqlite catalog + FTS5, scan/rebuild/status (+ sqlite-vec w/ embed)
  embed.rs      EmbeddingProvider (stub default; fastembed behind `embed`)
  retrieval.rs  RRF fusion + bounded snippets
  mcp.rs        rmcp 3.x stdio server
  service.rs    Streamable HTTP service (memor serve)
  watch.rs      notify + debouncer watcher (memor watch)
  main.rs       `memor` CLI
eval/           42-question regression set + fixture vault + smoke scripts
docs/           status, architecture, wiring, CI
```

## Security posture

- Vault-root confinement; rejects absolute paths, `..`, drive/UNC, reserved names.
- All note file IO goes through a `cap-std` directory capability.
- Symlinks, junctions, and reparse points are never indexed or followed.
- Front-matter `tags:`/`aliases:` (Obsidian-compatible) indexed and surfaced.
- Revision checks on mutation; tombstones + restore; external-edit detection.
- Audit log readable via `memor audit`; deleted notes listed via `memor list --deleted`.
- Bounded reads/results; no arbitrary SQL/shell; Markdown treated as untrusted.
