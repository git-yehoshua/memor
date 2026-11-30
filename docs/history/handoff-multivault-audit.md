# Handoff: multi-vault audit (measure + test + design proposal; audit-only)

Date: 2026-11-30. No source code changed, no commits, no installs. All
synthetic vaults lived under a throwaway dir (`$env:TEMP\memor-multivault`,
cleaned up at the end). Real vaults were only listed/measured, never
modified. Paths below are redacted to `<home>`, `<notes-vault>` (personal
vault, 71 notes), `<memor-bin>` (installed binary, embed build `0.1.0`).

Assumptions going in (from the task): one MCP entry + one watcher + one
loaded model per vault, no cross-vault search. Two of the three cost
assumptions were wrong in an interesting way — details in Phase 1.

## Phase 1: measurements

Environment: Windows, `FASTEMBED_CACHE_DIR=<home>\.cache\fastembed`
(64.1 MB, 11 files), on-disk model warm in OS file cache for most runs
(first-ever loads are slower — noted where relevant). Memory figures are
**private bytes** (committed, what matters for capacity); working set is
noted separately because Windows trims idle processes aggressively
(idle watchers show 6–21 MB working set while holding 92–225 MB private).

### 1a. Running processes (read-only listing)

| PID | Command | Priv | CPU total | Started |
|---|---|---|---|---|
| 103400 | `memor --vault <notes-vault> watch --embed` | 92 MB | 0.69 s | 2026-11-29 22:56 |
| 44488 | `memor --vault <notes-vault> mcp` (spawned by current OpenCode session) | 3.8 MB | 0.14 s | 2026-11-30 10:29 |

Notes: the watcher's parent is gone (orphaned, still running since 11-29 —
it survived its parent, which is fine and was left alone). The MCP process
had served no search yet in this session (3.8 MB = pre-search idle). The
`<notes-vault>` reference index: 71 notes, 1727 chunks, DB 7.3 MB
(14.5 MB with WAL/SHM etc. under `.memor/`).

### 1b. Synthetic vaults (generated, 20 / 100 / 300 notes)

Each note: title + 2 sections, ~200 filler words from a fixed wordlist,
seeded RNG — no real content. `init` + `embed` with the installed binary:

| Vault | Notes/chunks | `init` | `embed` (incl. model load) | DB size |
|---|---|---|---|---|
| vault20 | 20 / 60 | 0.38 s | 3.4 s (~18 chunks/s) | 1.8 MB |
| vault100 | 100 / 300 | 1.7 s | 13.4 s (~22 chunks/s) | 2.2 MB |
| vault300 | 300 / 900 | 3.7 s | 78 s (~12 chunks/s) | 3.3 MB |

Embed throughput variance (12–22 chunks/s) is batch/model-load noise, not a
vault-size effect. First-ever model load from cold disk adds ~2–3 s;
with a warm file cache the whole `embed` startup is sub-second (see 1e).

### 1c. `memor mcp` (stdio) per-process cost

Probed with a throwaway MCP client (initialize → N× `tools/call search`):

| Vault | After 1 search (priv / WS) | After 10 searches (priv / WS) | Growth? |
|---|---|---|---|
| vault20 | 19–21 MB / ~39 MB | 23–30 MB / ~36–42 MB | no (noise) |
| vault100 | — | ~26 MB / ~36 MB | — |
| vault300 | ~22 MB / ~40 MB | ~23 MB / ~42 MB | no |

First-search latency (includes per-call model load, warm file cache):
280–590 ms across runs/vaults. Follow-ups: 210–350 ms typical, occasional
~600 ms spikes (paging noise). **No memory growth over 10 searches.**
The stdio server loads the model per search call (`mcp.rs` `hybrid_search`
→ `BgeSmallEmbedder::load()` each call when vectors exist) and releases it
afterwards — so per-session cost stays ~20–30 MB private at the price of
~300 ms per hybrid search.

### 1d. `watch --embed` cost, model residency, edit behavior

| State | Priv | WS | Notes |
|---|---|---|---|
| Idle, model warmed, no edit yet | ~92 MB | ~21 MB | same for vault20 and vault100 — vault size irrelevant |
| 5 s after one note edit (reconcile + incremental embed of 3 chunks) | ~224–225 MB | ~164 MB | +~133 MB jump |
| +30 s / +60 s after edit | ~224 MB | 12 → 6 MB (OS trims idle WS) | private stays committed |
| After 3 sequential edits (vault100) | 225.3 → 225.4 → 225.3 MB | — | plateau, not a per-edit leak |

Interpretation: the warm embedder itself is ~92 MB resident (matches the
`<notes-vault>` watcher at 92 MB — **the model is already loaded there**).
The first incremental embed allocates a ~133 MB inference arena that is
never released (one-time step, then flat across further edits). Honest
steady-state budget per `watch --embed`: **~225 MB private**, not 92 MB.

### 1e. `serve` (warm model over HTTP)

Idle: 21 MB WS / 92 MB priv (model pre-loaded at startup — same as watch).
Warm search over Streamable HTTP: **147 ms** (vs ~300 ms stdio cold
per-call). After the first query, private also steps to ~225 MB (same
one-time arena as watch). So `serve` steady-state is also ~225 MB, and it
confirms the warm-model latency win (~150 ms saved per hybrid search).

### 1f. Scaling: 3× `watch --embed` at once

| PID | Vault | Priv (30 s after start) |
|---|---|---|
| 82640 | vault20 | 91.9 MB |
| 35888 | vault100 | 91.5 MB |
| 7568 | vault300 | 91.7 MB |
| Total | | **275.1 MB** |

**The model is duplicated per process** (92 MB × 3, no sharing). All three
warmed concurrently with no serialization delay. Watch warmup
(spawn → "embedder warmed" in log): ~0.7 s with warm file cache.
Cold `mcp` spawn-to-first-result wall time: ~0.7 s (spawn ~0.4 s + search
~0.35 s); add ~2–3 s if model files are cold on disk.

### 1g. Verdict in numbers (private bytes, settled state)

Per vault: watcher 225 MB + 2 concurrent MCP sessions × ~25 MB = ~275 MB.
Watchers-only uses the pre-edit 92 MB figure only for vaults that never
reconcile; **budget the settled 225 MB** (any edit triggers it permanently).

| Vaults | Watchers only | Watchers + 2 MCP sessions each |
|---|---|---|
| 1 | ~225 MB | ~275 MB |
| 2 | ~450 MB | ~550 MB |
| 3 | ~675 MB | ~825 MB |
| 5 | ~1.1 GB | ~1.4 GB |

Working set will read far lower (OS trims idle processes to <25 MB), but
committed private bytes are what exhaust RAM/swap. Assumption check:
"one loaded model per vault" is TRUE but understated — it is one model
*residence* (~92 MB) plus one inference arena (~133 MB) per process, and
the arena is allocated lazily on first use, not at startup.

## Phase 2: OpenCode V1 behavior (throwaway project dirs only)

Binary: OpenCode 1.19.5 (V1). Global config at
`<home>\.config\opencode\opencode.jsonc` was **read, never written**.
Throwaway dirs: `$env:TEMP\memor-multivault\proj-a` (with `opencode.json`)
and `proj-b` (with `opencode.jsonc` + vault + a cwd-logging wrapper script).

### Q1. Project-level config: filename, shape, merge?

**Works. Both `opencode.json` and `opencode.jsonc` in the project root are
picked up, using the V1 `mcp.<name>` shape (same as the global file), and
they MERGE with the global config.**

Evidence — `opencode debug config` with cwd=`proj-a` (global providers
elided; `mcp` section verbatim apart from path redaction):

```json
"mcp": {
  "Roblox_Studio": { "type": "local", "command": ["cmd.exe", "/c", "..."], "enabled": true },
  "memor":        { "type": "local", "command": ["<memor-bin>", "--vault", "<notes-vault>", "mcp"], ... },
  "proj-a-memor": { "type": "local", "command": ["<memor-bin>", "--vault", "<tmp>\\proj-a\\vault", "mcp"], ... }
}
```

Global entries plus the project entry, merged — not replaced. Matches the
documented precedence (global < project, merged).

### Q2. `opencode mcp list` from `proj-a`

Exact output (box-drawing verbatim, paths redacted):

```text
  MCP Servers
●  ✓ Roblox_Studio connected
      cmd.exe /c cd /d %LOCALAPPDATA%\Roblox && .\mcp.bat
●  ✓ memor connected
      <memor-bin> --vault <notes-vault> mcp
●  ✓ proj-a-memor connected
      <memor-bin> --vault <tmp>\proj-a\vault mcp
  3 server(s)
```

Global `memor` entry plus project entry, both connected.

### Q3. Spawn working directory

**The spawned `memor mcp` process runs with the project root as cwd.**
Evidence: `proj-b`'s project entry pointed at a wrapper `.bat` that
appended `%CD%` + args to a log file and then delegated to `<memor-bin>`:

```text
cwd.log:  CWD=<tmp>\proj-b ARGS="--vault" "<tmp>\proj-b\vault" "mcp"
```

and `mcp list` still showed `proj_b_memor ✓ connected` (full MCP
round-trip through the wrapper). Consequence: **auto-detecting a vault
from cwd is viable** — the server inherits the project root.

### Q4. Global agents vs project-server tools; name prefix

- Global agent files **do apply** in project sessions: `opencode debug
  agent build` with cwd=`proj-a` shows the 5 `memor_create_note` /
  `memor_update_note` / `memor_move_note` / `memor_delete_note` /
  `memor_restore_note` denies (and `tools` lists builtins only — MCP tools
  resolve at runtime, as `docs/opencode.md` already notes).
- Prefix rule (OpenCode docs "MCP servers → Names", confirmed for the 1.x
  line by the `replace(/[^a-zA-Z0-9_-]/g, "_")` sanitizer): tool name is
  `<server>_<tool>`, **hyphens are kept**. So `proj-a-memor` exposes
  `proj-a-memor_search`, `proj-a-memor_create_note`, …; `proj_b_memor`
  exposes `proj_b_memor_search`, … (both connected fine in `mcp list`).
- **Hazardous gap (config evidence, needs one live session to confirm
  enforcement): the build agent's 5 mutator denies name only `memor_*`.
  A project server's mutators (`proj-a-memor_create_note`, …) match none
  of them, so under allow-by-default they are permitted — the "coding
  agent can never mutate the vault" guard does not extend to project
  vaults.** Per-server deny blocks (or same-name servers, or read-only
  servers) are required for every added vault. The Notes agent (no
  `memor_*` denies at all) gets full tools on every server by design.

### Q5. Fallback without project config

**Not needed — project config works — but the fallback was verified
anyway: `OPENCODE_CONFIG=<tmp>\fallback\custom.jsonc`** (a copy of the
global file plus a `vault_bravo` entry pointing at synthetic vault100)
produced, from a config-less cwd:

```text
●  ✓ Roblox_Studio connected
●  ✓ memor connected
●  ✓ vault_bravo connected
      <memor-bin> --vault <tmp>\vault100 mcp
```

Custom-file entries connect. Per documented precedence the custom file
merges between global and project — **it cannot suppress the global
entries**, it only adds. There is no safe flag/env to *replace* the
global config; to test a config without the global servers you must
rename/temporarily move the global file (do that yourself with OpenCode
fully exited, and restore afterwards — not done in this audit).

No step required touching the global config; none was touched.

## Phase 3: source answers (read-only)

Refs are `src/<file>.rs:<line>` (approx).

### Q1. `--vault` / `MEMOR_VAULT` / cwd resolution; upward search?

`main.rs:23-25,184-189` — `vault_root()`: CLI `--vault` wins, else
`MEMOR_VAULT` env (clap `env = "MEMOR_VAULT"`, global arg), else
`current_dir()/vault`. **Nothing walks upward** looking for a vault or
marker. `Vault::open` (`vault.rs:47-54`) creates the dir if missing and
canonicalizes — **a typo'd `--vault` silently creates a fresh empty vault
instead of erroring** (worth a guard in any multi-vault design). The MCP
`initialize_vault` tool (`mcp.rs:216-237`) takes an optional absolute
`vault` path with no validation and also creates/scans it (see Q5).

### Q2. Model: per process, per vault, or shared? Could one `serve` host N vaults?

- stdio `mcp`: **per call**. `mcp.rs:539-581` — every hybrid search calls
  `BgeSmallEmbedder::load()` when vectors exist (no cache, no warm path).
  Matches the measured ~300 ms/search and flat ~25 MB/session.
- `serve`: **one model per process**, held on a dedicated thread.
  `mcp.rs:43-94` `WarmEmbedder` (mpsc channel + oneshot replies; the
  embedder is `!Send`, hence the thread). Pre-loaded at startup
  (`service.rs:152-173`).
- `watch --embed`: **one model per process**, `watch.rs:84-98` warmed once,
  `&mut` passed into each `reconcile` (`watch.rs:171-190`) for single-pass
  incremental embed.
- One `serve` hosting N vaults: yes, cleanly. `MemorService` holds only
  `vault_root: PathBuf` + flags + the vault-independent warm channel;
  every tool call opens a fresh short-lived `Store` (`mcp.rs:128-131`).
  A `HashMap<Name, PathBuf>` + per-call resolve would share the one model
  across vaults with no cross-vault state (each `Store` is per-vault).
  Small/moderate change, biggest cost is the tool-schema addition.

### Q3. `watch` per-vault state; one process for N roots?

Per-vault state is small and explicit: `Vault { root, dir }` handle
(`watch.rs:69`), `WatchConfig`, per-pass `ExcludeSet::load`
(`watch.rs:110`) and per-pass `Store::open` (`watch.rs:172`). The
debouncer watches exactly one root (`watch.rs:104`) but
`notify-debouncer-full` supports calling `watch()` once per root on the
same instance sharing the event channel. Generalizing `watch_loop` to
`Vec<Vault>` + route each event batch by path prefix + per-vault
`reconcile` is moderate work. Failure isolation needs designing in:
today a `Vault::open` failure at startup aborts (`?`, `watch.rs:69`) and
in-loop reconcile errors only `eprintln` per batch — a poisoned vault
would log-spam every batch, so per-vault disable/backoff belongs in the
proposal (see §4.3).

### Q4. Two processes, one vault (2× MCP + watcher): WAL + locking

`store.rs:80` sets `PRAGMA journal_mode=WAL` on every open (idempotent
DDL in `migrate`). WAL gives concurrent readers + one writer, which is
exactly the 2×MCP-reader + 1×watch-writer pattern — reads never block.
But: **no busy-timeout is set anywhere** (rusqlite default = fail
immediately with `SQLITE_BUSY`). Overlapping write transactions (MCP
`create/update/move/delete` vs a watcher reconcile `scan`, both in short
`conn.transaction()` blocks — `store.rs:313,348,378,403,950,1004,1545`)
can transiently fail one side with "database is locked". In practice
windows are milliseconds and MCP calls are seconds apart, but any
multi-process design should set a busy timeout (e.g. 5 s) and/or retry —
flagged as a small robustness fix, not a blocker. No lock files outside
SQLite's own `-wal`/`-shm` (both under `.memor/`, already excluded from
walks). I did not crash-test concurrent writes in this audit (would risk
nothing, but proves little beyond the documented SQLite semantics).

### Q5. Path confinement; "vault name" validation rules

All note-addressing tools (`read_note`, `read_section`, `get_backlinks`,
`create/update/move/delete/restore_note`) take **vault-relative paths**
validated by `Vault::resolve` (`vault.rs:70-163`): rejects absolute,
drive-letter, UNC, `..`, NUL/control chars, Windows reserved names,
trailing dots/spaces, non-`.md`, and symlinks (even in-vault ones);
plus a `cap-std` `Dir` capability handle so IO cannot escape the root
even on a validator bug. File IO for notes goes through the handle.
**Exception: `initialize_vault` (`mcp.rs:216-237`) accepts an arbitrary
absolute `vault` path, creates the directory, and scans it** — today any
agent caller can point the server at (and create + index) any path the
OS user can write. A "vault name" parameter must therefore be a
closed-world key, validated as: `[a-z0-9][a-z0-9_-]{0,63}` (reject
`.`, `/`, `\`, `:`, drive/UNC forms explicitly), resolved **only**
through the registry file — never joined as a path, never falling back
to a raw path. Consider also gating `initialize_vault`'s raw-path form
behind removal or an explicit allowlist when the registry lands.

## Phase 4: design proposal (no code — for approval)

Effort scale: S = hours–1 day, M = 2–5 days, L = week+. All proposals keep
the standing rule: agents pass names, never paths.

### P1. Vault auto-detect (marker + upward walk) — VIABLE, S

Phase 2 Q3 proves the spawned server's cwd is the project root, so this
works: on startup, walk upward from cwd looking for `.memor-vault`
(max ~8 levels, stop at filesystem root / `$home` boundary); file
contains either `vault = <name>` (registry reference, preferred) or a
relative path (resolves against the marker dir; absolute paths rejected).
Fallback chain: `--vault` flag > `MEMOR_VAULT` > marker > `default` from
registry > error (never silently `cwd/vault`, per the §3Q1 typo-trap).
Trade-off: magic-but-conventional; a vault used from two checkouts needs
the marker in each. Effort S (walk + parse + precedence, ~100 lines +
tests).

### P2. Registry (`~/.config/memor/vaults.toml`) — S, prerequisite for P3–P5

```toml
default = "notes"
[notes]
path = "<notes-vault>"      # absolute, canonicalized at load
[proj-a]
path = "<abs path to proj-a vault>"
```

Rules: user-writable file, `0600`-ish; names validated per §3Q5 regex;
paths must be absolute, canonicalized, and must exist (no auto-create —
kills the typo-trap); exactly one `default`. Agents pass `vault: <name>`
on every tool call (optional, defaults to `default` or the P1 marker
result). `initialize_vault` keeps working for bootstrapping but the raw
path form gets an explicit `--i-understand` style flag or is removed in
favor of registry+name. Trade-off: one more file to keep in sync when a
vault moves (mitigate with `memor vaults doctor` later). Effort S.

### P3. Single watcher (`memor watch --all`) — M, biggest win

One process over all registry vaults: one loaded model (~92 MB) + one
~133 MB arena = ~225 MB total instead of ~225 MB × N (saves ~225 MB per
additional vault at current prices; at 5 vaults ~1.1 GB → ~0.25 GB).
Design: `Vec<VaultState>`; one debouncer, `watch()` per root; route
batches by path prefix; reuse the existing per-vault `reconcile`
(share the single warm embedder `&mut` across vaults sequentially —
embeddings are vault-independent); per-vault try/catch with error
counters + backoff disable (a poisoned vault must never kill the loop or
spam: log, skip for N minutes, keep others reconciling). Trade-off: one
process is a single point of failure (mitigate: trivial restart, state
is derived anyway) and embed bursts from two vaults serialize (fine —
reconciles are seconds apart). Effort M (loop restructure + isolation +
`--all` plumbing + tests). **This is the cost center Phase 1 justifies.**

### P4. Cross-vault search — recommend NOT building (or explicit opt-in only)

Design if ever wanted: opt-in flag per call (`cross_vault: true`,
default false), run the same hybrid query per vault (sequential, shared
warm model), tag every `Hit` with its vault name (new `vault: String`
field — `Hit` currently has no provenance), merge with the existing
`rrf_fuse(lists, 60.0)` (`retrieval.rs:231`), cap per-vault contributions
(e.g. ≤3/vault, global limit unchanged) to bound the crowding problem:
without a per-vault cap the biggest vault eats the top-k and the caller
can't tell. Trade-offs: result attribution gets harder (every citation
needs its vault label or notes get mixed up — the exact failure mode the
standing rules guard against); latency = sum of per-vault queries;
ranking across vaults with different sizes/embeddings is heuristic soup.
Effort M (schema + merge + caps + prompt/docs updates). **Recommendation:
don't build it.** Per-vault MCP entries already give the agent explicit,
attributable search; cross-vault is a footgun for the "which vault said
this" problem. Revisit only with a concrete multi-project workflow that
can't be served by two sequential searches.

### P5. Do nothing (conventions + N MCP entries) — acceptable to ~2–3 vaults

With P0 (this audit's knowledge): project-level `opencode.json(c)` per
project (proven to merge), one MCP entry each, one `watch --embed` each,
plus per-server build-agent deny blocks (closing the §2Q4 gap is
mandatory, not optional). Cost from §1g: 2 vaults ≈ 550 MB, 3 ≈ 825 MB
committed — fine on a 16 GB machine; 5 vaults ≈ 1.4 GB + one-time
~1–3 min embeds each when created — tolerable but wasteful (4 redundant
model copies + arenas). Breaking point: ~4+ vaults, or any setup where
watchers get OOM-trimmed. No code, only config discipline.

### Recommendation

**Build P2 (registry, S) + P3 (`watch --all`, M) first, plus the two
small robustness items this audit surfaced: a `busy_timeout` on every
`Store::open` and closing/gating `initialize_vault`'s raw-path form.**
Skip P4. Evidence: Phase 1 shows watchers are the entire cost story
(~225 MB settled each, model duplicated, vault size irrelevant) while MCP
sessions are cheap (~25 MB, no growth) and project-level config already
solves the "one entry per vault" wiring for free (Phase 2). P1
(auto-detect) is viable but optional — explicit `--vault` per project
entry works today, so take P1 only if marker convenience outweighs the
magic. P5 ("do nothing") remains acceptable up to ~3 vaults; beyond that
the duplicated ~225 MB/watcher in §1g is the forcing function for P3.

## Cleanup

`$env:TEMP\memor-multivault` (synthetic vaults 20/100/300 with DBs, logs,
`proj-a`, `proj-b`, `fallback/`, wrapper scripts) and the probe scripts
(`gen_vaults.py`, `mcp_probe.py`, `serve_probe.py` under
`$env:TEMP\opencode`) were deleted after the measurements. One stray
audit-spawned `watch` on the throwaway tree (mistyped vault arg) was
stopped; the two pre-existing processes (Notes `watch --embed`, session
`mcp`) were never touched. Global OpenCode config and agents unmodified.

## State delta

- Changed: added `docs/history/handoff-multivault-audit.md` (this file).
  Nothing else in the repo.
- Pending (proposal only, needs approval): P2 registry, P3 `watch --all`,
  `busy_timeout`, `initialize_vault` raw-path gating, per-server build
  denies for any new project entry, optional P1 marker detect. P4
  cross-vault search explicitly recommended against.
- Hazardous (found, not fixed — audit-only): (1) build-agent mutator
  guard covers `memor_*` only — project-server mutators
  (`<server>_create_note`, hyphens kept) are allow-by-default until denied
  per server; (2) `initialize_vault` accepts and creates arbitrary paths;
  (3) no SQLite busy-timeout — concurrent writer races fail immediately;
  (4) `Vault::open` auto-creates missing dirs — `--vault` typos silently
  fork empty vaults. None were exercised destructively; all are
  read-the-code + config-evidence findings.
