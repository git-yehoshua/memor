# Memor — current capabilities (first-user report)

**Date:** 2026-11-28 · **Version:** 0.1.0 (unreleased, local builds only)
**Audience:** you, the first user. This document describes what the app can
do for you today, how to use it, and what is honestly still rough.

## Verdict

**Yes — usable now, for one person, on this machine.** The complete loop
works: keep Markdown notes in a folder, get them indexed (keywords +
meanings), search them from the terminal or through OpenCode, and edit them
through guarded tools that cannot silently destroy anything. Everything
below has been executed and verified, not just written.

What it is **not** yet: a polished product. No installer (needs a Rust
build environment — already set up on this PC), only a read-only web UI
(no in-app editing), no sync story of its own, tested by hand on Windows
only.

## What you can do today

### 1. Keep notes in a plain folder (your vault: `Documents\Notes`)

- Notes are ordinary `.md` files. They are the source of truth; the search
  index (chunks, FTS, embeddings) is rebuildable with `memor rebuild`,
  which preserves note IDs, revisions, tombstones, audit history, and
  trash, and snapshots the DB to `.memor/backups/` first.
- Optional YAML front matter (`tags:` / `aliases:`) is indexed and shown.
  `[link](other.md)` and `[[other.md]]` links build a backlink graph.
- OpenCode, VS Code, Obsidian, or Notepad can edit the same files; external
  edits are detected and reconciled, never silently overwritten.

### 2. Index and maintain it

| Command | What it does |
|---|---|
| `memor init / scan / rebuild` | Build, update, or fully rebuild the index |
| `memor watch [--embed]` | Stay running; auto re-index on every save |
| `memor status` | Notes, chunks, revisions, DB size, schema version |
| `memor doctor` / `memor validate` | Deep consistency check (files vs index vs vectors vs trash) |
| `memor embed` | Generate local meaning-vectors (one-time model download, then offline) |

Measured on the 29-note test vault: init 0.2 s, embed 1.3 s, DB 1.8 MB.
Live vault (`Documents\Notes`): 71 notes, 1714 chunks, 1714 vectors,
DB 7.6 MB, `doctor`/`validate` clean. `watch --embed` running in the
background (auto re-index + incremental embed on every save).

### 3. Find things (the core value)

- `memor search "query"` — hybrid keyword + semantic search, fused ranking.
  `--mode fts|vector|hybrid` available for comparison.
- Every hit carries a full citation: file, heading path, line range,
  snippet, content hash, revision, and which methods found it.
  Identical chunks collapse into one hit (`also_in`); each note keeps at
  most 2 chunks per answer (`more_in_note` counts the rest).
- Measured on a 42-question test battery: **34/34 answerable questions**
  retrieve the right note in the top 5; all snippets word-faithful.
- Semantic search understands paraphrase (`overnight job keeps failing`
  finds the nightly-sync note); keyword search nails identifiers, error
  strings, and config keys.
- `memor serve` runs a persistent local HTTP service so repeat searches
  take ~90 ms instead of ~350 ms (model stays loaded).
- MCP `intake_vault`/`checkpoint` are bounded (default 128 chunks / 10 s),
  single-flight via a vault lease, and `serve` reuses one warm model for
  searches and intake — partial progress is resumable and `already_running:true`
  prevents duplicate heavy workers (stdio stays cold between calls).

### 4. Read and navigate

- `memor read <path>`, `memor read-section <path> <heading>`, `memor list`,
  `memor list --deleted`, `memor backlinks <path>`.
- `memor serve` also serves a read-only local web UI at
  `http://127.0.0.1:8931/`: sidebar (Graph/Notes/Audit/Health), a dark
  SVG graph stage (deterministic layout, draw-on edges, search-hit
  highlighting and fireflies, folder/orphan/stale/conflict filters),
  centered search with a suggestion dropdown, and a right overlay drawer
  (Evidence, Note, Links, Info). It reuses the same `Store` calls through
  `/api/*` and adds no second service.
- The graph is layered (schema v3): explicit links (including
  `[[Note Title]]` resolved via unique title/alias), lexical title/alias
  mentions, and — on embed builds — calibrated semantic chunk-kNN edges with
  CSLS correction, stored with provenance in SQLite. Unresolved targets appear as
  dashed ghost nodes; `/api/graph` returns each edge's layer and confidence.
  Layout is component-packed and deterministic; labels are Auto/Off/All with
  collision culling, and HUD toggles hide/show layers, weak semantic edges,
  and ghosts.
  Leiden communities are stored at three resolutions with stable ids and
  deterministic labels. `memor graph build | status` rebuilds/inspects the
  layer.
- 22 MCP tools expose the same surface to AI agents over stdio
  (`memor mcp`) or HTTP (`memor serve` → `http://127.0.0.1:8931/mcp`).
  Both transports accept `--read-only`: the 8 note-mutating tools disappear
  from `tools/list` and direct calls fail with a structured `-32602`
  error — enforced server-side, not just by agent config. `scan_vault`,
  `intake_vault`, and `memor_checkpoint` (structured CAS checkpoint note
  path + sync/verify) remain available; direct note mutators stay hidden.

### 5. Write safely (nothing silently lost)

- `create` refuses overwrites; `update`/`delete` require the current
  revision ID or content hash — stale edits fail with the current version
  shown instead of clobbering.
- `delete` needs explicit `--confirm` and parks content in trash;
  `restore` brings it back with the same identity.
- `move` preserves the note's stable ID.
- Link approval: `propose_link` validates without writing; `accept_link`
  appends to a managed `## Related` section through the same CAS path;
  `reject_link` records the decision in `.memor/link-decisions.jsonl`, which
  survives `rebuild`.
- `memor audit` shows the full operation history (including conflicts
  and external edits).

### 6. Use it inside OpenCode (already wired on this PC)

- Two MCP servers registered globally and connected: `memor` (full)
  and `memor-ro` (`mcp --read-only`). Binary is built with
  `--features embed` for hybrid search.
- **Notes agent** (subagent): full `memor_*` tools (the 8 `memor-ro_*`
  duplicates are denied to avoid confusion), no shell/file-edit/web —
  ask it to find, summarize, and curate notes.
- **Coding agent guardrail**: verified live — the build agent sees
  exactly the 8 `memor-ro_*` tools (prefix keeps the hyphen:
  `memor-ro_search`, …), zero `memor_*` tools (all 13 denied
  individually — the V1 `tools` map has no wildcard), and refuses a
  delete request instead of executing it.
- Your vault now holds 71 real notes (starters + everything moved out
  of `Downloads`, which is empty of `.md` files): git-tracked on `main`
  (3 commits), fully scanned + embedded. A same-disk bare mirror was
  tried and then removed by your decision — no second copy, no cloud,
  deliberately out of scope.
- Dogfooding has started: misses and tool failures go in
  `eval/dogfood-log.md` (day 1 entry covers the `welcome`-search
  timeout saga and its root cause — see limitation 7).

### 7. Trust but verify

- `eval/` holds a 42-question regression battery with a committed fixture
  vault; `eval/run.ps1` replays FTS vs vector vs hybrid and checks
  citations and headings.
- `eval/mcp-smoke.ps1` and `eval/http-smoke.ps1` prove both transports
  end-to-end against real servers (including read-only blocks: 14-tool list,
  note-mutators hidden, derived sync kept, direct mutator calls rejected with
  a structured error on each transport). `http-smoke` also asserts the web UI shell, `/api/graph`
  node/edge shape, in-viewbox positions, and position stability.
- `eval/ui-browser-smoke.ps1` is an opt-in headless Chrome/Edge test that
  drives the real UI (graph render, filters, search highlighting, drawer,
  scope, Escape, zero console errors); it skips when Chrome/Node are absent.
- `eval/meta-run.ps1` covers meta task cost (recency/timeline/enumeration/
  backlinks/dilemma): tool calls, output bytes, wall ms per task.
- `eval/dogfood-log.md` is the running miss log for the next 2–4 weeks.
- The vault itself is git-tracked (`main`, `.memor/` ignored); routine
  is documented in `docs/vault-protection.md` — history only, no
  off-machine copy by your decision.

## Honest limitations (as of today)

1. **No installer.** Using it on another machine means installing Rust +
   C++ build tools and compiling. (Packaging is designed, on hold per
   your embargo on releases.)
2. **No editing UI, no windowed app, no mobile.** `memor serve` now offers
   a read-only local web UI (graph, search, notes, audit, health, reader);
   all writes stay in the CLI or the guarded MCP tools.
3. **Single user, one vault at a time.** No logins, sharing, or sync.
   The vault has local git history (your decision: no second copy, no
   cloud) — whole-disk loss is the one unprotected scenario.
4. **Windows-tested by hand.** Linux/macOS compile in CI but have never
   been run by a human here.
5. **English notes, Markdown only.** No PDF/Office/web ingestion.
6. **Unanswerable questions return ranked neighbors, not silence.** The
   server ranks evidence; the Notes agent is instructed to say "not
   found" when evidence is thin. A calibrated automatic cutoff needs a
   much bigger vault first (measured, not guessed).
7. **First embedding model download needs internet** (~40 MB download /
   ~64 MB on disk, once); afterwards everything works fully offline
   (verified). The model cache defaults to
   `%USERPROFILE%\.cache\fastembed` (stable per-user location, no setup
   needed — previously the cache was cwd-relative, so every fresh server
   process re-downloaded and in-agent search timed out with `-32001`;
   fixed, no timeout raise needed). `FASTEMBED_CACHE_DIR` on the MCP
   server entries and user environment remains as an explicit override.
   Note: the very first search after a rebuild still pays a one-time
   model load of a few seconds inside the server process.
8. **Version is still 0.1.0**, no tags, no changelog discipline yet —
   deliberately, until you lift the release embargo.

## Deliberately not built (with reasons)

- Installer / releases / versioning — embargoed by you.
- Reranking, Tantivy, LanceDB/Qdrant, multilingual embeddings — measured
  triggers not met (current retrieval already scores 34/34).
- Multi-user auth, SSO, remote hosting — no second user exists.
- Editing GUI / windowed app / mobile — the read-only web UI exists; see
  "branding and interface" below.

## Branding and interface: when?

**Branding can start now.** It touches no code paths: the name (`memor`,
CLI `memor`), a logo/icon, color language, tone of voice, and a
rewritten README for humans (current README is written for developers).
Nothing technical blocks it, and doing it early is good — it forces the
"what is this for" sentence to be sharp before an interface bakes in
assumptions.

**Update (2026-12-10): the local web UI is the chosen direction; the
read-only shell and graph are live.** Shipped on top of `memor serve`:
search, read, list, backlinks, audit, health, and a dark SVG + CSS graph
stage (deterministic Rust layout via `/api/graph`, seeded curved edges,
draw-on, search highlighting, fireflies; no canvas/WebGL). Layout v2 is
locked — left sidebar, centered search, right overlay drawer, light shell
with a dark graph stage. No in-app editing. The other directions remain
the longer-term menu:

1. **Local web UI on top of `memor serve`** (chosen) — richest
   interactions, cross-platform for free, reuses the tested HTTP API.
   Read-only slice + graph live.
2. **Terminal UI in Rust** (e.g. ratatui) — fastest to build, matches the
   CLI's spirit, zero new dependencies for users. Best if you live in
   the terminal.
3. **Obsidian plugin** — meet note-takers where they already write. Best
   if the vault becomes an Obsidian garden.
4. **VS Code extension** — matches the OpenCode workflow. Best if most
   retrieval happens mid-coding.

Suggested order: brand now (parallel, non-blocking) → dogfood CLI+MCP
for a few weeks and note which interactions repeat → pick the interface
that serves those interactions → then lift the release embargo so the
thing can actually ship.
