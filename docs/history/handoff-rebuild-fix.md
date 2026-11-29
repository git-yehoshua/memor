# Handoff: rebuild preserves identity and history

No commits, tags, or version bump. Nothing run on `Documents\Notes` or
`memor\docs`. All probes in `$env:TEMP` throwaways or the repo's eval.

## 1. Phase 1 findings (callers, tables, urgency)

- **Callers:** exactly one — CLI `Cmd::Rebuild` → `rebuild_with_excludes`
  (`main.rs:336`). MCP tools (`initialize_vault`, `scan_vault`) and
  `watch` (including overflow/uncertainty → `reconcile` →
  `scan_with_excludes`) never touch the destructive code. No test called
  `rebuild` before this task. **Not urgent in the automatic sense** — only
  a human typing `memor rebuild` after reading the old docs could trigger
  it. The danger was instructional.
- **Tables:** identity/history = `notes` (UUID row), `revisions`,
  `tombstones` (+ `.memor/trash/*`), `audit` (loosely linked).
  Derived = `chunks`, `chunks_fts`, `links` (`src_note` is a note UUID),
  `tags`, `aliases`, `vec_chunks`, `vec_map`. Neither = `meta`.
  References all key off `note_id`/`chunk_id` as documented in the handoff.
- **Scan reuse:** `scan_with_excludes` already implements every branch —
  unchanged hash skips silently (no audit row), changed → external-update,
  reappeared → external-restore, new → external-create, missing → tombstone,
  excluded → tombstone-free purge (verified working, untouched).
- **Chunk IDs:** regenerated on re-chunk (new UUIDs, pointed at the
  *current* revision — no new revision, no audit). Unchanged notes keep
  chunk IDs **and** vectors (zero re-embed). Content-hash chunk IDs were
  considered and rejected as a bigger identity change than needed.
- **Snapshot:** `.memor/backups/` (git-ignored via `.memor/`, never
  indexed — `".memor"` is a default exclude dir), `VACUUM INTO`
  (bundled SQLite ~3.50, needs ≥3.27; no open txn at entry), naming
  `memor-backup-YYYYMMDD-HHMMSS[-n].db`, retention last 3, just-taken
  never pruned (sorts last by construction). Cost ≈ 1× DB, ≤3× retained.
  Snapshot failure aborts before any change.
- **chunker_version:** `meta` key, `CHUNKER_VERSION = "1"` (= CRLF-fixed
  chunker). Written on fresh-DB open (no chunks yet) and by rebuild;
  DBs with chunks and no marker are legacy → `doctor` warns (not error;
  `validate` stays green). First run: one full in-place re-chunk.
- **`--reset-identity`: not added.** True fresh starts are `delete .memor
  + init` (manual, explicit). No demonstrated need for a flag.
- **Must-fix lines found:** ARCHITECTURE "reconstructs everything",
  vault-protection "no need to back up .memor" (+ missing tombstone/audit
  truth), USAGE doctor+troubleshooting rebuild lines, STATUS, README,
  lib.rs/vault.rs/store.rs crate docs, doctor `fts-drift` text. CLI
  `Rebuild` help ("derived indexes") was already accurate — extended with
  preserves + snapshot.

## 2. Design (as implemented)

`rebuild_with_excludes` = **snapshot → `scan_with_excludes` verbatim →
re-chunk pass → orphan-vector purge → marker stamp → one `rebuild` audit
row.** The pass re-reads each live, non-excluded, on-disk note, verifies
the hash, compares fresh vs stored `(heading, text)` pairs, and reuses
`rewrite_chunks` (per-note txn, derived rows only, current revision ID)
**only** for drifted notes. Tombstoned notes are skipped (chunks stay
restorable). One deviation from the proposal recorded honestly: the swap
is per-note transactions via the existing function, not one giant txn —
WAL lock held across file IO while `watch` may be running is the worse
trade; the snapshot is the rollback story. Steady-state rebuild costs
exactly one audit row (unchanged files skip silently).

## 3. Tests (written first: 7 failed pre-fix, 1 guard passed)

10 new `store.rs` tests, all green (default suite 67, embed suite 71):
UUIDs + revisions + audit+1-only; tombstone survives and restores;
trash-missing CRLF restore byte-identical; edited/deleted/new-on-disk via
normal paths; excludes purge intact; CRLF re-chunk keeps UUID; noop
rebuild changes nothing (chunk IDs, revisions, +1 audit); snapshot taken
+ retention 3; embed-gated vectors-kept and orphan-purge (manual drift
via SQL). `doctor` warns `stale-chunker` on legacy DBs (warn only).

## 4. Before/after (throwaway vault, 12 notes incl. 1 CRLF + 1 deleted)

- Before: notes 11, chunks 13, revisions 13, deleted 1, audit 14.
- `rebuild`: "1 notes, 13 chunks (0 re-chunked, identity and history
  preserved)" + `snapshot: ...\.memor\backups\memor-backup-*.db`.
- After: notes 11, **all 11 UUIDs identical**, revisions 14 (+1
  `external_update` for the on-disk edit; edited note kept UUID, new rev),
  deleted 1 (same tombstone id), audit 16 (+external_update +rebuild —
  **no duplicate external_create**), chunks 13, CRLF note still 2 chunks.
- Restore proof: snapshot copied over the DB → 11/13/13/1, audit 14,
  tombstone back, `doctor` clean, vector search returns hits.

## 5. Phase 3 results

- `fmt --check`, clippy default + embed (`-D warnings`) clean.
- Tests 67 / 71 green. All three smokes green.
  `eval/run.ps1`: hybrid 34/34, fixture notes unchanged
  (`eval/results.json` reverted). Adversarial 51/51, **zero worse**.
- Scan-after-fix note: unchanged vaults still report "0 changed" (hashes
  over raw bytes) — the re-chunk pass is what applies drift, inside
  rebuild only, as designed.

## 6. Exact commands for me (print-only, NOT run)

```powershell
# 0. Stop watch, back up the real DB somewhere stable:
Get-Process -Name "memor" -ErrorAction SilentlyContinue | Stop-Process
Copy-Item "C:\Users\Admin\Documents\Notes\.memor\memor.db" "D:\backups\memor-notes-$(Get-Date -Format yyyyMMdd).db"
# 1. Install current code, then per vault:
cargo install --path . --features embed --locked
& "$env:USERPROFILE\.cargo\bin\memor.exe" --vault "C:\Users\Admin\Documents\Notes" rebuild
& "$env:USERPROFILE\.cargo\bin\memor.exe" --vault "C:\Users\Admin\Documents\Notes" embed
& "$env:USERPROFILE\.cargo\bin\memor.exe" --vault "C:\Users\Admin\Documents\Notes" doctor
# same three for the docs vault path; restart watch --embed afterwards.
```

Expected on Notes: one snapshot line, `*_notes re-chunked only for the
6 CRLF files_*` (chunk count rises ~12), UUIDs/audit/tombstones intact
(`audit` +2 max: external_update only if a file changed under you).

## 7. Noticed but not touched

- Single giant txn for the whole rebuild was proposed and deliberately
  not done (§2).
- `get_meta`/`set_meta` cfg gates lifted (always compiled now).
- Tombstoned-then-restored byte-identical notes keep old chunker chunks
  until a later content change (hash-equal skip); rare, logged, out of
  scope.
- `doctor` stale-chunker check reads chunk count first (empty vaults
  never warn).
