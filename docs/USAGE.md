# Memor daily use

One person, one PC, one vault. Everything here is copy-pasteable from
PowerShell. The command is `memor` (the old `brain` name is gone).

## Install and upgrade

Prereqs: stable Rust via rustup (see `rust-toolchain.toml`), this repo
checked out locally.

```powershell
# From the repo root:
cargo install --path . --features embed --locked
```

That puts the optimized binary at `%USERPROFILE%\.cargo\bin\memor.exe`
(e.g. `C:\Users\Admin\.cargo\bin\memor.exe`). The `--features embed`
flag is what gives you meaning (vector) search; without it you get
keyword-only search.

Check it:

```powershell
# If ~/.cargo/bin is on PATH:
memor --version
# If that says "not recognized" (it did on this PC on 2026-11-29),
# use the full path — same binary, same result:
& "$env:USERPROFILE\.cargo\bin\memor.exe" --version
# memor 0.1.0 (<hash>): the git commit the binary was built from.
# A -dirty suffix means the build tree had uncommitted changes;
# (unknown) means no git data at build time. If the hash does not match
# the repo HEAD, reinstall before trusting a version-gated check.
```

### If `memor` is not found: the PATH fix (one time, your call)

`cargo install` drops the binary in `~/.cargo/bin`, but that folder is
only useful if it is on your User `PATH`. This shell did not have it.
To fix (new terminals only — I did not change your PATH):

1. Settings → "Edit environment variables for your account" →
   select `Path` under user variables → Edit → New →
   `C:\Users\Admin\.cargo\bin` → OK out.
2. Or in PowerShell (run once, then open a new terminal):
   `[Environment]::SetEnvironmentVariable("Path", [Environment]::GetEnvironmentVariable("Path","User") + ";$env:USERPROFILE\.cargo\bin", "User")`
3. Open a **new** terminal and run `where.exe memor` — it should print
   the `memor.exe` path. `memor --version` then works everywhere.

### Upgrade (exact steps, in this order — Windows locks running binaries)

On Windows you cannot overwrite a running `.exe`. The old setup ran
`memor` straight out of `target\debug`, so every rebuild fought the
running `watch` and MCP servers. The installed binary fixes that, but
you still must stop it before upgrading:

```powershell
# 1. Stop everything running memor (watch, MCP servers):
Get-Process -Name "memor" -ErrorAction SilentlyContinue | Stop-Process
# 2. Update the source:
git pull
# 3. Reinstall (same command as install):
cargo install --path . --features embed --locked
# 4. Confirm + restart watch (see below):
& "$env:USERPROFILE\.cargo\bin\memor.exe" --version
# 5. Re-chunk every vault (chunking rules changed: CRLF files used to
#    collapse into one chunk per section). Rebuild re-reads the Markdown
#    with new chunk IDs, so all vectors are pending again — embed right
#    after, then confirm clean:
& "$env:USERPROFILE\.cargo\bin\memor.exe" --vault "<vault>" rebuild
& "$env:USERPROFILE\.cargo\bin\memor.exe" --vault "<vault>" embed
& "$env:USERPROFILE\.cargo\bin\memor.exe" --vault "<vault>" doctor
```

OpenCode MCP servers restart themselves on the next session (each
session spawns a fresh server), so there is nothing to restart there.
`watch --embed`, if you run it, must be started again by hand (or it
comes back on next login — see below).

## Multiple vaults (one UI, a vault switcher)

A vault is the unit of memory: each has its own `.memor/memor.db`, its own
derived graph, embeddings, and communities. One `serve` process can expose
several vaults through a registry, and the UI switches between them.

```powershell
# Register an initialized vault (path must contain .memor/memor.db):
memor vaults add "C:\Users\Admin\Documents\Notes" --name "Notes"
memor vaults add "C:\Users\Admin\Documents\Projects\BANDAI PATS\Bandai-Bnpi-Pats" --name "Bandai PATS"
memor vaults list
memor vaults remove bandai-pats

# Serve the registry (one port). --vault / MEMOR_VAULT picks the primary.
memor serve --port 8931
```

- The registry lives at `%APPDATA%\memor\vaults.json`; override with
  `--registry <file>` or `MEMOR_VAULT_REGISTRY`.
- The sidebar shows the vault name; click it to switch. The selection is kept
  in `?vault=<id>` (deep-linkable) and `localStorage`, so a refresh returns to
  the same vault.
- `?vault=<id>` selects the vault for every read endpoint. Only registered ids
  are accepted; the browser never passes a path.
- The switcher hides itself when only one vault is registered.
- MCP is unchanged: each MCP server is bound to one vault (project configs pin
  theirs). The registry is a UI concern.

### Stopping serve

```powershell
memor serve --end        # stop ALL serve processes (any port/vault), then exit
.\scripts\stop-serve.ps1 # same, works against older installed binaries too
.\scripts\stop-serve.ps1 -Port 8932 -WhatIf   # list one port's serve, don't stop it
```

Neither touches `memor mcp` / `memor watch` processes. (The upgrade
procedure above still stops everything — a running `memor.exe` locks the
binary file on Windows, which serve-only stopping does not release.)

## Write-through cost (why a write feels instant)

`create` / `update` rebuild only the derived edges that touch the changed
note (links are re-extracted for that note alone; inbound title mentions are
rescanned only when the title changes). Measured on a 285-note vault:
`create` ~0.38 s, `update` ~0.25 s end to end (a bare `status` is ~0.1 s);
before the scoped rebuild the same write took ~2.8 s. A scoped rebuild is
proven equal to a full rebuild by
`store::tests::scoped_write_through_matches_full_rebuild`.

## Daily loop

- **Notes live** in your vault: `C:\Users\Admin\Documents\Notes`
  (plain `.md` files; git-tracked on `main`, `.memor/` ignored).
  Edit them with anything — VS Code, Obsidian, Notepad.
- **The index stays fresh** via one long-running process:
  ```powershell
  memor --vault "C:\Users\Admin\Documents\Notes" watch
  ```
  It re-scans on every save and, in an embed build, embeds changes and
  refreshes semantic edges/communities automatically (`--embed` is kept for
  compatibility; non-embed builds stay lexical-only and report processing
  incomplete). Leave it running; Ctrl-C stops it. (Set it to start at login —
  next section — and you never think about it again.)
- **Checkpoint after a slice:** `memor checkpoint` runs scan + intake +
  status and exits nonzero if embeddings are pending or semantic data is
  stale. Pass `--path <note> --commit <hash> --branch <name> --verification
  "<summary>" --follow-up "<item>"` to write the checkpoint note in one step
  (updating an existing note requires `--expected`).
- **Manual commands** (same `--vault` flag every time):
  ```powershell
  memor --vault "C:\Users\Admin\Documents\Notes" scan
  memor --vault "C:\Users\Admin\Documents\Notes" search "pruning roses"
  memor --vault "C:\Users\Admin\Documents\Notes" status
  memor --vault "C:\Users\Admin\Documents\Notes" doctor
  ```
- **Adopting an existing project:** point `--vault` at the project root.
  `init`/`scan` never modify your files (only `.memor/` is written), but two
  things need your eyes. First, `.memor/` lands in the project root — `init`
   prints a one-line reminder to add `.memor/` to `.gitignore` when the root
   is a git repo (memor never edits your `.gitignore`). Second, `scan` prints
   a skipped-file report naming the excluded dirs (`excluded dirs 2
   [.memor, node_modules]`), plus `non-markdown [.txt 9, …]` and `symlink`
   counts — add `--verbose` to list every skipped path. Built-in excludes
  (`node_modules`, `.git`, `target`, `vendor`, `build`, `dist`, `.venv`,
  `__pycache__`, `.memor`) apply everywhere with no setup; hidden folders
  like `.github` or `.cursor` stay indexed unless you exclude them. Your own
  rules go in `<vault>/.memorignore` (one directory name or vault-relative
  glob per line, `#` comments, no negation), or pass `--exclude <pattern>`
  to `init`/`scan`/`watch`/`rebuild` for a one-off run. Excluded notes are
  purged from the index only — files are never touched — and come back as
  normal new notes if you un-exclude them. `status` carries the same skip
  counts, and `doctor` honors the same rules. UTF-8 BOM files are fine
  (titles and sections parse normally); `create`/`update` store bytes
  verbatim and never add or strip a BOM.
- **Agents and large backlogs:** MCP `intake_vault` is bounded (default 128
  chunks / 10 s per call) and single-flight across processes, so agent tool
  calls stay under client timeouts and cannot pile up duplicate workers. Call
  it again until `completed:true`; if `already_running:true`, wait and check
  status. Semantic edges/communities rebuild only when all chunks are embedded.
- **Token-lean MCP reads (2026-12-30 audit):** MCP `search`/`get_context` hits
  are compact by default (path, title, heading, line range, snippet, recency,
  stale flags, backlink count, conflict hint when present); pass
  `provenance=true` only for writes/audit (note/chunk/revision IDs, content
  hash, method, score, sources). `get_context` expands only stale/superseded
  notes; multiple notes matching is normal retrieval, not a conflict.
  `list_notes` defaults to 20 compact rows (`fields="*"` for full Note
  objects); `audit_log` defaults to 20 entries; `read_note` defaults to 8000
  chars (prefer `read_section`); MCP JSON is compact. `get_context` keeps the
  standing-rules text off by default — pass `include_rules=true` once per
  session to pin it (~700 tokens), and `include_recent=false` /
  `include_audit=false` for lean repeat calls. `tools/list` carries a
  5-minute cache TTL for cache-capable clients. For cross-session deltas,
  `audit_log`/`list_notes` accept `since` (RFC3339 or YYYY-MM-DD) and
  `audit_log` accepts `after_id` (exact audit id); save the newest id in the
  checkpoint note as the next cursor (CLI: `memor audit --since/--after-id`,
  `memor list --since`).
- **Embedding the whole vault:** one `memor embed` now loops in batches
  until nothing is pending (progress on stderr, JSON summary on stdout), so
  after `init` + `embed`, `doctor` is clean with no repeat runs. `--limit N`
  caps a run at N chunks. `watch --embed` still embeds one bounded batch per
  save by design.
- **Agents:** ask the **Notes agent** (subagent) to find, summarize,
  and curate — it gets the full `memor_*` tools. The **coding agent**
  (build) uses the same `memor` server with the 8 note-mutators denied
  individually in its agent frontmatter; `intake_vault`, `scan_vault`, and
  `memor_checkpoint` (the sanctioned structured, CAS-guarded checkpoint note
  path + sync/verify) stay usable. Project vaults such as Bandai PATS pin
  `--read-only` on the project MCP entry, which enforces the same split
  server-side. You do not choose per question; you choose per agent, and
  the wiring (below) enforces it.
 - **When to run `memor doctor`:** after a crash/power loss, if search
   results look stale despite `watch` running, or when `validate` fails
   in CI. `doctor` reports; `memor rebuild` regenerates derived data
   (chunks, FTS, links, tags, vectors) from the Markdown while preserving
   note IDs, revisions, tombstones, audit history, and trash — and
   snapshots the DB to `.memor/backups/` first:
  ```powershell
  memor --vault "C:\Users\Admin\Documents\Notes" doctor
  memor --vault "C:\Users\Admin\Documents\Notes" rebuild
  ```
- **Wiring (already done on this PC):** `~/.config/opencode/opencode.jsonc`
  holds one `memor` entry (full, stdio) for the Notes agent and most
  sessions; the build agent guardrail is its 8-mutator deny list, not a
  second server. Project vaults can override the `memor` entry with
  `--read-only` (Bandai PATS does). Both paths use
  `C:\Users\Admin\.cargo\bin\memor.exe`. `FASTEMBED_CACHE_DIR` is kept as
  an explicit override on entries that set it (new setups don't need it —
  the cache defaults to `%USERPROFILE%\.cache\fastembed`).
  Verify with `opencode mcp list`.

## Start `watch --embed` at login (pick one; task not created for you)

Both options run the same thing:
program `C:\Users\Admin\.cargo\bin\memor.exe`,
arguments `--vault "C:\Users\Admin\Documents\Notes" watch --embed`.

### Option A — Task Scheduler (recommended: restarts on failure)

1. Start → `Task Scheduler` → Create Task (right pane, **not**
   Basic Task — you need the full dialog).
2. General tab: Name `memor watch`, "Run only when user is logged on",
   "Run with highest privileges" **off**.
3. Triggers tab → New → Begin the task: **At log on**, your user,
   Enabled on.
4. Actions tab → New → Action: Start a program.
   Program: `C:\Users\Admin\.cargo\bin\memor.exe`.
   Arguments: `--vault "C:\Users\Admin\Documents\Notes" watch --embed`.
   Start in: `C:\Users\Admin\Documents\Notes` (optional).
5. Settings tab: check "If the task fails, restart every" → 1 minute,
   "Stop the task if it runs longer than" → **off** (watch never exits).
6. OK, enter your password if asked, then right-click → Run once to
   test; check `Get-Process memor`.

### Option B — Startup shortcut (simpler, no auto-restart)

1. Win+R → `shell:startup` → Enter (opens your Startup folder).
2. Right-click → New → Shortcut. Location:
   `C:\Users\Admin\.cargo\bin\memor.exe --vault "C:\Users\Admin\Documents\Notes" watch --embed`.
   Name it `memor watch`.
3. Right-click the new shortcut → Properties → Run: **Minimized**
   (keeps a console window out of your face, still closable).
4. Double-click it once to test; log off/on to confirm it returns.

## Troubleshooting

- **Stale index (search misses a note you just saved):**
  `watch` was probably not running. Run `memor scan` once, then
  `memor doctor`. If `doctor` reports errors, commit the vault and
  `memor rebuild` (snapshot automatic to `.memor/backups/`; history
  preserved). If misses persist, log them in `eval/dogfood-log.md`.
- **Model cache re-downloading (per-session downloads, `-32001`
  timeouts in agents):** fixed by the per-user default — the embedding model
  lives in one stable place (`%USERPROFILE%\.cache\fastembed`) with no env
  setup. `FASTEMBED_CACHE_DIR` remains as an explicit override (both MCP
  entries still set it). If timeouts return: run `memor doctor` and check
  the `model_cache` path it prints, then look for stray `.fastembed_cache`
  folders (a killed retry once left one under `Personal Projects/`).
  Delete strays; keep the one in `%USERPROFILE%\.cache\fastembed`.
- **Locked binary on rebuild (`cannot remove ... memor.exe` /
  `os error 5`):** a running `watch` or MCP server holds the file.
  Stop them first (`Get-Process memor | Stop-Process`), then rebuild /
  reinstall. This is exactly why daily use runs the **installed**
  binary, not `target\debug\`: rebuilding the repo no longer touches
  the running copy.
- **MCP `-32001` (request timed out) on first search after a rebuild:**
  expected once — the server is loading the model cold (~64 MB on disk,
  a few seconds). Retry. If it repeats every call, check `memor doctor`'s
  `model_cache` path (and stray warnings) — the cache location, not the
  timeout value, is the culprit.
- **`memor` not recognized in a new terminal:** `~/.cargo/bin` is not
  on `PATH` there — see "the PATH fix" above. The MCP entries use the
  absolute path, so agents are unaffected.

## Verification checklist

The exact commands used to verify a change live in
`docs/DEVELOPMENT.md` ("Verification checklist").

## Agent guidance (`memor instructions`)

The `search`, `create_note`, and `update_note` tool descriptions carry
short usage guidance with every `tools/list`: when to search memor
(project decisions, conventions, environments — not pure code
questions), how to cite (path and heading), and what to say when
results are weak ("not found in the indexed docs"). What they cannot
do: carry project-specific facts. The guidance is generic on purpose;
project facts live in vault notes, never in the descriptions.

`memor instructions` prints the same guidance as one paste-ready block
(no vault needed — it prints the same text everywhere):

```powershell
memor instructions
```

For a repo whose `AGENTS.md` cannot be edited, save the block to a
local instructions file of your own and point your agent setup at that
file instead.
