# Handoff: safety gaps — audit + fixes + verification (COMPLETE)

Date: 2026-11-30. Follow-up to `handoff-multivault-audit.md`, which found
three safety gaps independent of multi-vault. Phase 1 (audit) approved,
Phase 2 (implement) and Phase 3 (verify) done. No commits, tags, or
version bump. Paths redacted (`<memor-bin>`, `<notes-vault>`, `<tmp>`);
counts only, no note content. All live tests ran against throwaway vaults
(deleted afterwards) plus one throwaway OpenCode project dir. Real vaults
were never written; the global OpenCode config was read, never edited.

## 1. `initialize_vault` takes an arbitrary path (confirmed live)

Code: `src/mcp.rs:216-237`. The tool accepts `{"vault": "<any path>"}`,
calls `Vault::open()` on it (which `create_dir_all`s — `src/vault.rs:47-54`),
then `Store::open()` + `scan()`. No validation of any kind.

Live test (server started with `--vault <tmp>\vaultA`, then called):

| Call | Result |
|---|---|
| `initialize_vault {"vault": "<tmp>\vaultB"}` (B holds 1 marker note, no `.memor/`) | `"vault ready at <tmp>\vaultB (1 notes, 1 chunks)"`; `vaultB\.memor\memor.db` created (135,168 bytes); separate CLI `status` on B shows the note indexed (1 note / 1 chunk / 1 revision) |
| `read_note {"path": "bbb-note.md"}` (B's marker, same server) | `"note not found: bbb-note.md"` (error) — later tools stay pinned to the configured vault A; the foreign vault is **not** readable through this server afterwards |
| `initialize_vault {}` (no arg) | `"vault ready at <tmp>\vaultA (1 notes, 1 chunks)"` — configured-vault path works |
| `initialize_vault {"vault": "<tmp>\vaultB-ghost"}` (nonexistent) | `"vault ready at <tmp>\vaultB-ghost (0 notes, 0 chunks)"` — **the directory and `.memor/` were created** (`Test-Path` true for both) |

So the audit's claim is confirmed with one refinement: the tool does
create `.memor/`, scan and index `.md` files found there, and discloses
the absolute path plus note/chunk counts — but it does **not** return note
content or paths, and it does **not** re-point the server (subsequent
tools keep serving the configured vault). Impact: an agent can create
directories anywhere the OS user can write, plant index DBs, and probe
path existence/counts — a confinement violation even though content stays
unreadable through this server.

Every other MCP tool parameter taking a path is vault-relative and goes
through `Vault::resolve` (`src/vault.rs:70-163`) before use:

| Tool | Path params | Validated? |
|---|---|---|
| `scan_vault`, `status`, `list_notes` (limit only), `search` (query/limit/per_note) | none (query is text, not a path) | n/a |
| `read_note` (`mcp.rs:282-307`), `read_section` (`:309-329`), `get_backlinks` (`:358-372`), `create/update/delete/restore_note` (`:377-482`), `move_note` (`:418-438`) | `path` (plus `from`/`to`) | yes — `v.resolve()` first; failures return tool-level errors, not exceptions |
| `initialize_vault` (`mcp.rs:216-237`) | `vault` (absolute) | **no** — the gap |

(`read_note_by_path` itself, `src/store.rs:656`, does not validate, but
all MCP and CLI callers resolve first — verified at each call site.)

## 2. SQLite: open sites, pragmas, and a reproduced "database is locked"

All runtime connections go through one choke point: `Store::open`
(`src/store.rs:40-58`) — used by every CLI command (`src/main.rs`,
17 call sites), every MCP tool (`src/mcp.rs:128-131`, per-call),
`serve` (per request), and `watch` reconcile (`src/watch.rs:172`).
`Store::open_at` (`src/store.rs:60`) has no callers. The embedder thread
holds no DB connection. The only pragma set anywhere is
`PRAGMA journal_mode=WAL` in `migrate` (`src/store.rs:80`). **No
`busy_timeout` (or any other pragma) is set** — rusqlite default applies:
a contended write fails immediately with `SQLITE_BUSY`.

Repro on a throwaway vault (second process holds `BEGIN IMMEDIATE` +
`INSERT`, i.e. a second writer, for 20–30 s):

- `memor create locked-note.md` while the lock is held →
  `Error: database is locked` / `Caused by: Error code 5: The database
  file is locked`, measured 4 consecutive times at 5.6–5.7 s elapsed
  (baseline `status` on the same vault: 128 ms). The ~5.6 s is observed
  but unexplained in code — there is no retry loop in memor (checked) —
  and it ends in failure either way; the lock holder (30 s) was never
  waited out. A `status` (read-only) issued under the same write lock
  also took ~5.6 s, consistent with `migrate`'s DDL needing a write lock
  on every open.
- 40 concurrent `memor create` processes against the same throwaway vault
  (2 × 20-way races): **0 failures** — the per-command write window is
  milliseconds and process spawn staggers them, so CLI-vs-CLI overlap is
  narrow. The realistic overlap is a watcher `reconcile` (one transaction
  covering a whole scan — seconds on a large vault) vs an MCP mutation,
  or any future long writer.

Conclusion: the failure is real and deterministic under true write
overlap; the pre-existing code could not wait it out. **Correction to the
Phase 1 wording added in Phase 2: the code did not lack a timeout
entirely — rusqlite 0.37 applies a 5000 ms default busy timeout on every
`Connection::open` (`inner_connection.rs:119`,
`sqlite3_busy_timeout(db, 5000)`; documented in `busy.rs:24-25`). The
observed ~5.6 s failure was that default expiring (5 s + startup), because
the lock holder held the lock for 20–30 s. A 5000 ms named constant would
therefore have been a no-op.**

## 1b. Fix 2 decision (Phase 2 pre-check)

Verified in the vendored dependency source (above) — no behavior test
against the default was needed beyond the code read plus the Phase 1
timing evidence (failures at 5.6–5.7 s, matching a 5 s timeout). Decision:
**longer named constant, no transaction restructuring.** Rationale:
`scan_with_excludes` already works in short per-note transactions
(`store.rs`, `write_tx` sites), so writer-vs-writer overlaps are brief;
restructuring `watch` reconcile would risk revision/audit consistency for
no measured gain. The constant is `Store::BUSY_TIMEOUT = 30 s`
(`store.rs`), set explicitly on every `Store::open` (rusqlite's default
"may be subject to change" per its own docs, so pinning ours is load-
bearing, not cosmetic). 30 s covers a full watcher reconcile of a large
vault while still failing closed with an actionable message
(`map_busy_error`: names the vault path, says to wait and retry).
All 7 write-transaction sites now go through `write_tx()`, which uses
`IMMEDIATE` (lock taken at BEGIN) so contention surfaces inside the
mapped helper instead of at some later statement.

## 3. `--vault` / `MEMOR_VAULT` resolution; `init` vs the rest

Code: `src/main.rs:23-25,184-189`. Precedence: `--vault` flag >
`MEMOR_VAULT` env > `current_dir()/vault`. Nothing walks upward; nothing
checks existence. `Vault::open` creates a missing dir silently.

Live matrix on throwaway paths (all confirmed):

| Command on missing dir | Result |
|---|---|
| `status` | exit 0, empty-vault JSON, **dir + `.memor/memor.db` created** |
| `search hello` | `[]`, **dir created** |
| `init` | `vault ready at <path> (0 notes, 0 chunks)` — the one command where creating is correct |
| Existing dir with `.md` but no `.memor/` + `status` | exit 0, **0 notes** (no scan — `status` never scans), **DB file created** |
| `MEMOR_VAULT=<tmp>\vaultA` + bare `status` | resolves to vaultA (1 note) — env precedence works |
| bare `status` with cwd containing `./vault/` (+1 note, no `.memor/`) | uses `./vault`, creates DB, reports 0 notes |

So any command except `init` will happily "succeed" against a typo'd or
missing vault — including materializing an empty DB there. The fix must
keep `init`-creates while every other command refuses a vault whose
`.memor/memor.db` is absent, naming the path and pointing at `memor init`.

## 4. Same-name project server: replace (per key), guard intact

Throwaway project `$env:TEMP\sg-audit\proj-same` with `opencode.json`
defining `mcp.memor` → throwaway vault (global config untouched).
`opencode debug config` from that cwd shows merge-at-top-level,
replace-per-key: `Roblox_Studio` retained, `memor` == the project entry.

Exact `opencode mcp list` from the project dir (redacted):

```text
  MCP Servers
●  ✓ Roblox_Studio connected
      cmd.exe /c cd /d %LOCALAPPDATA%\Roblox && .\mcp.bat
●  ✓ memor connected
      <memor-bin> --vault <tmp>\proj-same\vault mcp
  2 server(s)
```

The global Notes-vault `memor` entry is fully replaced for sessions in
this project — no `OPENCODE_CONFIG` fallback was needed (project config
alone suffices; global file never edited). Tool-name consequence: the
server is still named `memor`, so by the `<server>_<tool>` normalization
rule tools are still `memor_search`, `memor_create_note`, … — **the
build-agent `memor_*` deny list applies unchanged**. This is the safe
pattern for the docs: per-project same-name override keeps the V1 guard
(no wildcard) working; a differently-named project server would need its
own 5 deny entries (§2Q4 of the previous audit still stands).

## 5. What was implemented (Phase 2)

Tests were written first and confirmed red on unmodified code (behavioral
red for gating/contention; compile red for the new `BUSY_TIMEOUT` const
and schema test), then implemented:

1. `initialize_vault`: `VaultParams` struct deleted; the tool takes no
   parameters and operates only on the configured vault (`src/mcp.rs`).
   Unknown caller-supplied fields (e.g. a stale `{"vault": ...}`) are
   ignored by the router — the server keeps serving its configured root.
   `memor init` (CLI) remains the only thing that creates a vault
   directory; the tool creates `.memor/` inside the existing root via the
   normal `Store::open` path.
2. `BUSY_TIMEOUT = 30 s` named constant, applied in `Store::open` (and
   `open_at`'s shared path); `write_tx()` helper (`IMMEDIATE` + mapped
   error) at all 7 write-transaction sites; `map_busy_error` wraps
   contention failures with the vault path and a retry hint
   (`src/store.rs`).
3. `migrate` skips DDL when the stored `schema_version` is current
   (`schema_current`, ~10 lines + test), so read-only commands never need
   the write lock. Covered by `reads_do_not_need_write_lock`: open + read
   under a held write lock succeeds (failed at 5 s before the fix). Note:
   a vault with `meta` intact but tables deleted externally no longer
   self-heals on open — that state now surfaces via `doctor` instead.
4. Gating: `Vault::open_existing` (refuses a missing root, no creation)
   + `Vault::require_initialized` (refuses a missing `.memor/memor.db`).
   `Store::open_existing` enforces both. Every non-`init` entry point
   uses them: all CLI commands, `watch_loop` (+ reconcile), `serve_http`
   (before bind/model load), `MemorService::vault/store` (so a running
   MCP server refuses too), and the `mcp` CLI arm fails fast at startup.
   `init` keeps `Vault::open` + `Store::open`. Both error messages name
   the path and say to run `memor init --vault <path>`; a `\\?\`
   verbatim prefix from canonicalization is stripped for display.
5. Docs (`docs/opencode.md` §1b new, §3 extended): per-project servers
   must reuse the name `memor` (same-name override replaces the global
   entry, so project sessions never see the Notes vault, and `memor_*`
   denies keep working); V1 no-wildcard limitation restated for
   differently-named servers.
6. `eval/adversarial/run.ps1`: `scan` → `init` for the index step
   (identical rescan when initialized; self-bootstraps on a fresh clone
   under gating). No smoke/eval script needed other changes; all fixture
   DBs already exist on disk.

## 6. Verification (Phase 3)

- `cargo fmt --check`: clean (after one `cargo fmt` on the new test file).
- `cargo clippy --locked --all-targets -- -D warnings`: clean.
- `cargo test --locked`: 72 lib + 14 `safety_gaps` + 1 version, all pass.
- `cargo test --locked --features embed`: 76 lib + 14 + 1, all pass.
- Smokes (embed debug binary): `mcp-smoke` all green (incl. 13 tools,
  8-tool read-only view), `http-smoke` all green (warm search 58 ms,
  Origin/binds/token), `adoption-smoke` all green.
- `eval/run.ps1 -Vault eval/vault`: hybrid answerable 34/34 in top-5;
  `eval/results.json` reverted afterwards.
- `eval/adversarial/run.ps1`: all categories at parity; per-question
  comparison of `results.json` vs frozen `baseline.json` on
  `expected_in_top5`/`citations_ok`/`heading_ok`: **zero worse**;
  `results.json` reverted afterwards.

Before/after, demonstrated live on throwaway vaults with the fixed binary
(Phase 1 "before" in §§1–3 above):

| Bug | Before | After |
|---|---|---|
| `initialize_vault` path | `{"vault": B}` created + indexed B, echoed its counts | argument ignored: serves the configured vault, foreign dir never created |
| Lock contention | `create` under a held lock → `database is locked` (code 5) after ~5.6 s | write waits out a 7 s lock and succeeds; reads work under a held lock |
| Missing vault | `status` exit 0, empty JSON, dir + DB silently created | `Error: vault directory does not exist: <path>; run \`memor init --vault <path>\` to create it`; nothing created |

## 7. Install commands (for you to run — NOT run here)

```powershell
cargo install --path "C:\Users\Admin\Documents\Projects\Personal Projects\memor" --features embed --locked
& "$env:USERPROFILE\.cargo\bin\memor.exe" --version
opencode mcp list
opencode debug agent build
```

The installed binary and the OpenCode wiring were deliberately left
untouched: reinstall + `mcp list` re-check are yours.

## Cleanup

`$env:TEMP\sg-audit` (Phase 1) and `$env:TEMP\sg-after` (Phase 2/3
demos) deleted; `Test-Path` false for both. Generated `eval/results.json`
and `eval/adversarial/results.json` reverted (only the intentional
`adversarial/run.ps1` edit remains). No stray test processes; the two
pre-existing `memor` processes (Notes watcher, session MCP) were never
touched. Global OpenCode config and agents unmodified.

## State delta

- Changed: `src/vault.rs` (`open_existing`, `require_initialized`,
  `MissingRoot`/`NotInitialized`, friendly-path display),
  `src/store.rs` (`BUSY_TIMEOUT`, `open_with_busy_timeout`,
  `open_existing`, `write_tx` + 7 call sites, `map_busy_error`,
  DDL-skip), `src/main.rs` (gating on every non-`init` arm, `mcp` startup
  gate, `embed` gate before feature split), `src/mcp.rs`
  (`initialize_vault` pathless, `vault()`/`store()` → existing-only),
  `src/watch.rs` + `src/service.rs` (startup gates),
  `tests/safety_gaps.rs` (new: 14 tests), `src/store.rs` + `src/mcp.rs`
  unit tests (6 new), `Cargo.toml` (dev-deps for tests only),
  `docs/opencode.md` (§1b, §3), `eval/adversarial/run.ps1`
  (`scan` → `init`), this file. Nothing committed, no tags, no version
  bump.
- Pending (yours): run the §7 install commands; optionally re-verify
  `opencode mcp list` shows the single `memor` entry afterwards.
- Hazardous (all three now fixed, verified above): arbitrary-path
  `initialize_vault`, writer-vs-writer `SQLITE_BUSY`, silent empty-vault
  fork. Residual notes: DDL-skip no longer self-heals externally-deleted
  tables (use `doctor`); a >30 s sustained write storm still fails one
  side loudly by design.
