# Handoff: rebuild fix applied to real vaults (with rollback ready, unused)

No pushes, tags, or version bump. One commit made (`55c2dd5`, below). No
note content beyond paths and counts. `watch --embed` restarted with its
original arguments at the end.

## 1. Process/binary facts

- Before: one process, PID 172548,
  `memor.exe --vault "C:\Users\Admin\Documents\Notes" watch --embed`.
  Stopped; confirmed none remain. (MCP servers spawn per session; only
  memor processes were touched, never OpenCode itself.)
- Installed binary before: 41,020,416 bytes, mtime 2026-11-29 21:27:59,
  `rebuild --help` = old text (no preserves/snapshot) → reinstall required.
- After `cargo install --path . --features embed --locked` (140 s):
  41,124,864 bytes, mtime 22:52:35, `--version` 0.1.0, help shows the new
  "Preserves note IDs, revisions, tombstones, audit history, and trash;
  snapshots the DB to .memor/backups/ first".

## 2. Backup (rollback point, verified)

- `C:\Users\Admin\Documents\Backups\memor\20261129-224945\memor.db`
  (7,577,600 bytes; no -wal/-shm present). SHA-256 source == copy:
  `8DB0B77598963D36D7B7ED1AD950E9D62AF161AE974F509CCEEF03CF86B969E9`.
- Notes git tree was clean (`main` @ `d5413d3`) — nothing to commit.

## 3. Commit (`55c2dd5`, not pushed)

Staged everything, ran `git grep -n -i -E "BANDAI|PATS|bnpi"` after
staging: only the reviewed sanitized filename labels in the crowding
handoff's move table. `git check-ignore -v docs/private` confirms it
stays out. `docs/findings/pats-lessons.md` skimmed (counts only).
Message lists adoption + crowding + CRLF + rebuild-identity. Tree clean
afterwards. Left uncommitted: this file (deliverable) — and nothing else
(the prior dogfood entry went in with this commit).

## 4. Gate (throwaway `$env:TEMP\memor-gate`, deleted afterwards)

6 notes (1 CRLF) + 1 tombstone via `memor delete --confirm`. After
`init`+`embed`: ids recorded, audit 7, tombstone listed. After `rebuild`:
snapshot path printed; **all 5 live UUIDs identical**; tombstone still
listed; audit 8 (exactly +rebuild); `embed` embedded 0 (vectors kept);
`doctor` clean. All five requirements passed — real vault approved.

## 5. Notes vault — Phase 4 table (before → after)

| Check | Expected | Actual |
|---|---|---|
| Note IDs | all identical | **71/71 identical** |
| `list --deleted` | same tombstone | same (`...0cf73a9b`, probe-delete-me) |
| Revisions | unchanged | 73 → 73 |
| Audit entries | before + 1 | **73 → 74** (only +rebuild; zero `external_create` dupes) |
| Chunks | ~+12 (6 CRLF notes) | **1714 → 1727 (+13)** |
| `embed` | ~changed chunks | 33 embedded (the 4 re-chunked notes' chunks); vectors 1727 = live chunks, **0 orphans** |
| `doctor` | clean + marker | clean; pre-rebuild showed the expected one-time `stale-chunker` warn (old chunks, new binary), gone after |
| `.memor\backups\` | one new snapshot | `memor-backup-20261129-145337.db`, printed by rebuild |
| Notes git | unchanged | clean |

Rebuild output line: "0 notes, 1714 chunks (4 re-chunked, identity and
history preserved)" — 4 of the 6 CRLF notes split (2 were single-chunk
either way). Repeat rebuilds on a throwaway report 0 re-chunked
(steady-state; no flap). No rollback needed.

## 6. Docs vault (`init` only, never `rebuild`)

`init` → 8 notes / 59 chunks; skipped names history + private; `embed`
59 vectors; `doctor` clean with **no** chunker warning (fresh vault gets
the marker at creation). `list` = README, USAGE, DEVELOPMENT, ci,
opencode, ARCHITECTURE, vault-protection, findings/pats-lessons — no
history/private/STATUS. `git status docs/` clean (`.memor/` ignored).
Probes (hybrid, verified in source): upgrade → USAGE upgrade section;
model cache → ci Model cache; rebuild preserves → ARCHITECTURE
derived-data rule (+ vault-protection 2nd). 3/3 correct.

## 7. Restored state + anything unexpected

- `watch --embed` restarted with identical arguments (PID 103400,
  confirmed via command line). Live check `search "welcome"` → welcome
  note rank 1. Final: Notes 71/1727/73/1; docs 8/59; Notes git clean.
- Unexpected (minor, understood): `embed` after rebuild embedded 33
  chunks, not just the +13 delta — the 4 re-chunked notes' full new
  chunk sets needed vectors (old rows dropped with the rewrite). Counts
  reconcile exactly (1727 vectors, 0 orphans), so this is correct, not
  waste: changed notes re-embed, unchanged notes embed zero.
- Repeat-rebuild steadiness was verified on the throwaway (0 re-chunked
  twice in a row); the same-start_byte ORDER BY concern from the design
  phase does not flap in practice.
