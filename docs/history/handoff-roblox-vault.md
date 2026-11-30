# Handoff: first project vault (BOPLUX Roblox game) — COMPLETE

Date: 2026-11-30. No commits, tags, or version bump (per task rules).
Owner approvals were obtained before Phase 1 remediation (reinstall) and
before Phase 2 (setup). Secrets: none present in any config block below.

## Paths

- Project (ROBLOX_PROJECT_PATH): `C:\Users\Admin\Documents\BOPLUX`
- Vault: `C:\Users\Admin\Documents\BOPLUX\knowledge`
- Project MCP config (created): `C:\Users\Admin\Documents\BOPLUX\opencode.json`
- This handoff: `<memor repo>\docs\history\handoff-roblox-vault.md`
  (memor repo = `C:\Users\Admin\Documents\Projects\Personal Projects\memor`)
- Global config (read-only, never edited):
  `C:\Users\Admin\.config\opencode\opencode.jsonc`
- Global Notes vault (untouched): `C:\Users\Admin\Documents\Notes`

## Phase 1 pre-check findings (read-only)

1. **Project layout.** Top-level: `.git/`, `.wwg/`, `Assets/`,
   `ReplicatedStorage/`, `ServerScriptService/`, `ServerStorage/`,
   `StarterCharacterScripts/` (empty), `StarterGui/`,
   `StarterPlayerScripts/`, `AGENTS.md`, `BOPLUX.rbxl`, `CHANGELOG.md`,
   `README.md`, `temp_backup.lua`, `temp_objective.lua`,
   `TestBotScript.luau`. No Script Sync config file exists in the repo
   (mapping is Studio-plugin-side); the five folders named in the task all
   exist as top-level dirs, so `knowledge\` overlaps nothing.
   Existing docs/notes folders: none (`docs/`, `knowledge/` absent;
   `.wwg/wiki/` is the project-truth system, separate).
   `.gitignore`: did NOT exist. `git status --short` (pre-existing dirt,
   untouched): `M BOPLUX.rbxl`,
   `M ServerScriptService/MapRuntime/MapDresser.luau`,
   `M ServerScriptService/MapRuntime/MapRuntime.server.lua`.
2. **Project `opencode.json`: did NOT exist** (checked with hidden files).
   The Studio MCP connection lives in the GLOBAL config
   (`~/.config/opencode/opencode.jsonc` — note: `.jsonc` with comments,
   not `.json`). Global `mcp` servers: `Roblox_Studio`
   (`cmd.exe /c cd /d %LOCALAPPDATA%\Roblox && .\mcp.bat`) and `memor`
   (`C:\Users\Admin\.cargo\bin\memor.exe --vault
   C:\Users\Admin\Documents\Notes mcp`,
   `FASTEMBED_CACHE_DIR=C:\Users\Admin\.cache\fastembed`). No secrets in
   either entry. Deviation: with no project file, there was nothing to
   "back up" and no existing entries to preserve; the project file was
   created with ONLY the `memor` entry (global `Roblox_Studio` still
   applies through top-level merge; verified in Phase 3).
3. **Installed memor: OUTDATED — safety gap reproduced, STOP raised.**
   `memor 0.1.0` (no build hash), 41,124,864 bytes, mtime 2026-11-29.
   Safety test on throwaway `.../Temp/memor-safety-test-throwaway-12345`:
   `memor --vault <throwaway> status` exited 0 and SILENTLY CREATED the
   directory + `.memor/memor.db` (193,456 bytes). Throwaway deleted
   afterwards. Per the task rule this blocked Phase 2 until reinstall.
4. **Proposal (approved as drawn):** vault =
   `<project>\knowledge\` — no overlap with any Script Sync folder;
   `.memor/` git-ignored at any depth; project `opencode.json` gains one
   `memor` entry mirroring the global entry's shape with the vault path
   swapped. No `.memorignore` needed (vault holds only seed `.md`;
   `.memor/` is auto-excluded; `opencode.json`/`.gitignore` live outside
   the vault). `.fastembed_cache/` WAS added to `.gitignore` as well —
   see Phase 2 note.

## Reinstall (owner-approved 2026-11-30, out-of-scope override)

- Source tree already contained the refuse-missing-vault fix
  (`src/vault.rs` `Vault::open_existing`, `src/store.rs::open_existing`,
  `src/main.rs` gate; working tree dirty: 8 modified + 3 untracked, fix
  uncommitted — no commits made).
- `cargo.exe` not on PATH; used
  `C:\Users\Admin\.cargo\bin\cargo.exe install --path . --locked
  --features embed`. First attempt failed: `memor.exe` locked by two
  running MCP server processes (PIDs 103400, 188028); both stopped, reran,
  replaced OK. Note: other sessions' Notes MCP servers were stopped and
  respawn on next use.
- After: `memor 0.1.0 (de5cf9f-dirty)`, 41,060,864 bytes,
  2026-11-30 17:46. Re-test on two fresh throwaways: `status` and
  `search` both refuse —
  `Error: vault directory does not exist: <path>; run
  'memor init --vault <path>' to create it`, exit 1, nothing created.

## Phase 2 setup (owner-approved)

1. `memor --vault <project>\knowledge init` →
   `vault ready at ... (0 notes, 0 chunks)`; `doctor` → `ok: true`.
2. Created `.gitignore` with `.memor/` (+ `.fastembed_cache/`, see 6).
3. Created `opencode.json` (no `.bak`: no prior file — deviation noted
   above). JSON validated via parse round-trip. Final merged `mcp` block:
   ```json
   {
     "$schema": "https://opencode.ai/config.json",
     "mcp": {
       "memor": {
         "type": "local",
         "command": [
           "C:\\Users\\Admin\\.cargo\\bin\\memor.exe",
           "--vault",
           "C:\\Users\\Admin\\Documents\\BOPLUX\\knowledge",
           "mcp"
         ],
         "enabled": true,
         "environment": {
           "FASTEMBED_CACHE_DIR": "C:\\Users\\Admin\\.cache\\fastembed"
         }
       }
     }
   }
   ```
4. Seed notes (7 files, each starting `DRAFT: review before trusting`,
   one topic per file, no duplicated content):
   `design/overview.md`, `design/mode-chameleon.md`,
   `design/mode-grid-chase.md`, `design/mode-bamsak.md`,
   `design/open-questions.md`, `dev/setup.md`,
   `decisions/log.md` (empty date/decision/reason/alternatives-rejected
   template, no entries invented).
5. `scan` → 7 changed notes, 22 chunks. `embed` → 22/22 vectors,
   model `BAAI/bge-small-en-v1.5`. `doctor` → `ok: true, notes: 7`.
   `status` → 7 notes / 22 chunks / 7 revisions / 0 deleted / 0 links.
   DB: file `knowledge\.memor\memor.db` = 1,740,800 bytes;
   `status db_size_bytes` = 1,773,568 (includes WAL).
6. **FastEmbed cache consolidation.** The `embed` run (no env set) wrote
   ~64 MB to `<project>\.fastembed_cache\`. Moved the model dir into the
   env-canonical `C:\Users\Admin\.cache\fastembed\` (deleted transient
   `.lock` files with it), removed the project-local dir, appended
   `.fastembed_cache/` to `.gitignore`, re-ran `embed` with
   `FASTEMBED_CACHE_DIR` set → `embedded: 0, vectors: 22` (provider
   loads from the shared cache; no duplicate download). Anyone running
   CLI `embed` without the env var gets a local cache dir that is at
   least git-ignored.
7. Watcher: NOT started, per task.

## Phase 3 verification

1. `opencode mcp list` (opencode 1.19.5, from project dir) — exact output:
   `Roblox_Studio ✓ connected`
   (`cmd.exe /c cd /d %LOCALAPPDATA%\Roblox && .\mcp.bat`) and
   `memor ✓ connected`
   (`C:\Users\Admin\.cargo\bin\memor.exe --vault
   C:\Users\Admin\Documents\BOPLUX\knowledge mcp`). 2 servers.
2. **Isolation.** `status` = 7 notes (seeds only). Notes-only probes
   (`PATS`, `Hyper-V`, `thermal label printing`) against the project
   vault return ZERO `fts` hits — all returned hits are `vector`-only
   noise from seed files at tiny scores (~0.014–0.016), and every
   returned path is under `knowledge/`. No Notes content is served in
   this project. (No Notes content is reproduced anywhere in this file.)
   Caveat for the eval log: hybrid vector search returns low-score
   neighbors for ANY query rather than an empty list, so "no hit" must be
   read as "no FTS hit + no foreign path", not "empty result".
3. `opencode debug agent build` from the project shows the same 5 denies:
   `memor_create_note`, `memor_update_note`, `memor_move_note`,
   `memor_delete_note`, `memor_restore_note` — each `"action": "deny"`.
4. **Eight-question table** (`memor --vault knowledge search`, top hit):

   | # | Question | Top hit | Method/sources/score | Verdict |
   |---|---|---|---|---|
   | 1 | Sak's shield cooldown? | `design/mode-bamsak.md` | hybrid fts+vector 0.0328 | Correct: 15 s, 10 s on kill-while-up |
   | 2 | What happens to tagged players in Grid Chase? | `design/mode-grid-chase.md` | hybrid fts+vector 0.0328 | Correct: jail near guards' side, teammate rescue |
   | 3 | Which currency does the marketplace use? | `design/overview.md` | hybrid fts+vector 0.0328 | Correct: game's own currency, not Robux |
   | 4 | How many seconds is Sak's stealth? | `design/mode-bamsak.md` | hybrid fts+vector 0.0325 | Correct: 2.5 s |
   | 5 | Which Script Sync folders are synced? | `dev/setup.md` | hybrid fts+vector 0.0328 | Correct: all five listed |
   | 6 | What is undecided about Bam? | `design/open-questions.md` | hybrid fts+vector 0.0328 | Correct: detection/counter vs stealth; Bam kit beyond range |
   | 7 | What is the Robux price of a crate? (unanswerable) | `design/overview.md` | hybrid fts+vector 0.0328 | NO abstention: returns spending/currency chunks, no price |
   | 8 | Which server region is used? (unanswerable) | `dev/setup.md` | hybrid fts+vector 0.0323 | NO abstention: lexical "server" match (Studio MCP), no region |

5. **Live OpenCode build session** (`opencode run --agent build` in this
   project): `memor_search` for "Sak's shield cooldown" worked
   (found `design/mode-bamsak.md`, agent read the note and reported
   15 s / 10-s-conditional correctly). Delete request for
   `design/mode-bamsak.md` was REFUSED — agent reported only read tools
   (`memor_search/read_note/read_section/list_notes/get_backlinks/
   status/scan_vault/initialize_vault`) are exposed, no delete/write
   path exists, and it did not work around the refusal. Note verified
   intact afterwards.
6. `git status --short`: pre-existing `M BOPLUX.rbxl`,
   `M ServerScriptService/MapRuntime/MapDresser.luau`,
   `M ServerScriptService/MapRuntime/MapRuntime.server.lua` (untouched);
   new untracked `?? .gitignore`, `?? knowledge/` (7 seed `.md`),
   `?? opencode.json`. `git check-ignore -v` confirms
   `knowledge/.memor/memor.db` ignored via `.gitignore:1:.memor/`;
   seed `.md` files are NOT ignored (trackable).

## Memory measurements (no watcher left running)

- `memor mcp` idle (stdio held open, 15 s + 5 s samples): RSS
  9,900,032 bytes both samples = **9.4 MB**. Caveat: model weights are
  lazily loaded / mmap'd — this is cold-idle RSS, not peak under query.
- `memor watch` (no `--embed`) idle: RSS 13,258,752 → 10,940,416 bytes
  = **12.6 → 10.4 MB**. Both processes stopped after measuring; no
  `memor` process remains.
- Data point for the later decision: both idle footprints are ~10 MB —
  watcher cost is negligible next to Studio/VS Code; the real decision
  axis is staleness risk vs manual `scan`+`embed` friction, not RAM.

## Week-one checklist (write into handoff — here it is)

- Before each session: if notes changed, `scan` then `embed` (no watcher
  yet). With `FASTEMBED_CACHE_DIR` set, `embed` reuses the shared model
  cache: `$env:FASTEMBED_CACHE_DIR="C:\Users\Admin\.cache\fastembed"`.
- Each time you make a design decision, add one line to
  `decisions/log.md` with the reason. Notes agent may draft it; you
  approve.
- Log every miss in the memor repo's `eval/dogfood-log.md` with generic
  labels only (query type, expected note, what came back, suspected
  cause). Known initial entries: unanswerable questions do NOT abstain
  (Q7/Q8 returned nearest chunks); vector-only noise (~0.015) accompanies
  every query — read FTS hits first.
- Success signals to record after a week: times the agent found a
  decision you would otherwise have re-explained; times it returned
  something wrong or stale and acted on it; times you avoided writing a
  note because of friction; times you wished the coding agent could write
  to a note directly.

## Operator notes for future sessions

- Seed notes are DRAFT and unreviewed: do NOT copy them into
  `.wwg/wiki/` as confirmed truth until the owner reviews each file.
- Seed facts came from the task brief only; anything beyond them
  (e.g. GDD/BRD content already in the Notes vault, mode win conditions
  beyond what is written) must NOT be merged into seed files without
  owner sign-off.
- If `memor.exe` is ever replaced while an MCP server holds it, the
  installer fails with "Access is denied (os error 5)" — stop the
  `memor` processes first, then rerun install.

## State delta

- Changed:
  - `C:\Users\Admin\.cargo\bin\memor.exe` reinstalled from memor-repo
    source (`0.1.0 (de5cf9f-dirty)`, embed features on); missing-vault
    refusal verified.
  - `C:\Users\Admin\Documents\BOPLUX\knowledge\` created, `memor init`
    + `scan` + `embed` (7 notes / 22 chunks / 22 vectors) + `doctor`
    clean; DB 1,740,800 bytes on disk.
  - `C:\Users\Admin\Documents\BOPLUX\opencode.json` created (single
    `memor` MCP entry, project vault); validated.
  - `C:\Users\Admin\Documents\BOPLUX\.gitignore` created
    (`.memor/`, `.fastembed_cache/`).
  - BGE-small model consolidated into
    `C:\Users\Admin\.cache\fastembed\` (shared cache).
  - Phase 3 verification complete: MCP list, isolation, 5-denies guard,
    8-question table, live build-agent search+delete-refusal, git status.
- Pending:
  - Owner review of the 7 DRAFT seed notes (then they can graduate into
    `.wwg/wiki/` truth if accepted).
  - Watcher-vs-manual decision (idle RSS measured: mcp 9.4 MB,
    watch ~10–13 MB; friction/staleness signals to be collected
    week-one).
  - `eval/dogfood-log.md` miss logging during the week (owner habit).
  - Memor-repo working tree still dirty (safety-gap fix uncommitted) —
    memor-repo-side concern, no action taken here per no-commit rule.
- Hazardous:
  - None introduced. Pre-existing repo dirt (`BOPLUX.rbxl`,
    `MapDresser.luau`, `MapRuntime.server.lua` modifications) was left
    untouched. No production, auth, billing, or irreversible action
    taken. Two `memor` MCP server processes were stopped for the
    reinstall (respawn on next use; no data at risk).
