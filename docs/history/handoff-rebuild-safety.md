# Handoff: rebuild destroys history — verified, restored, do not rebuild yet

Date 2026-11-29. Vault `Documents\Notes` restored byte-identical to its
pre-check state (proof below). **Do not run `rebuild` on any real vault
until rebuild preserves history (fix proposed in §5).** No commits for
this handoff or the dogfood entry; the two repo commits (§7) are done.

## 1. Before-checks (read-only, installed 0.1.0 binary)

- `audit --limit 1000`: **73 entries** = 71 `external_create` + 1 `create`
  + 1 `delete`. Saved full list + id→path map to
  `$env:TEMP\memor-rebuild-before-{list,deleted,ids}.json/txt`.
- `list --deleted`: **1 tombstone** — `notes/probe-delete-me.md`,
  `deleted_at 2026-11-28T11:21:22Z`, reason "phase 2 probe cleanup".
- `status`: **71 notes, 1714 chunks, 73 revisions, deleted 1**,
  DB 7610368 bytes. Notes git repo clean (`main`, 3 commits).

## 2. Code finding (the gap is real, in `rebuild_with_excludes`)

```rust
DELETE FROM chunks_fts; DELETE FROM chunks; DELETE FROM revisions;
DELETE FROM notes; DELETE FROM tombstones; DELETE FROM links;
DELETE FROM tags; DELETE FROM aliases;
```

- Wiped: `notes` (**all UUIDs**), `revisions`, `tombstones` (deleted-note
  restore info), plus derived `chunks`/`chunks_fts`/`links`/`tags`/`aliases`.
- NOT wiped: `audit` (rows survive; a `rebuild` row is appended),
  `vec_chunks`/`vec_map` (orphaned — see §6), `.memor/trash/*` files
  (orphaned on disk once their tombstones are gone).
- So "rebuildable" is true for the **search index only**. Trash-missing
  restores, `list --deleted`, revision history, and any external note-ID
  references do not survive a rebuild.

## 3. Empirical run (backed up first)

- Backup: `.memor/memor.db` (7,577,600 bytes, no WAL/SHM) copied to
  `$env:TEMP\memor-db-backup-20261129-212649\`. Notes repo needed no
  commit (clean). Two `memor` processes stopped for the install.
- `cargo install --path . --features embed --locked` OK (1m03s).
- `rebuild`: **71 notes, 1726 chunks** (+12 from the 6 CRLF notes),
  `embed` 1726, `doctor` clean.

## 4. After-checks (the loss, then the restore)

- `audit`: **145 entries** (73 old + 71 duplicate `external_create` +
  1 `rebuild`). Preserved but polluted.
- `list --deleted`: **empty** — the probe tombstone is gone; its trash
  file is unrestorable through the app.
- UUIDs: same 71 paths, **0/71 IDs survived** (all `Uuid::new_v4`).
- Restored the backup DB file over `.memor/memor.db`, re-ran checks:
  status 71/1714/73/1 byte-identical, **71/71 UUIDs match the
  before-file**, audit back to 73, tombstone back with the same
  note_id/path/timestamp/reason. Vault is whole; nothing to redo.

## 5. Proposed fix (more important than anything in the CRLF handoff)

`rebuild` (and `rebuild_with_excludes`) must preserve identity/history
tables and regenerate only derived ones: keep `notes` (UUID, path,
title, revision pointer), `revisions`, `tombstones`, `audit`, `links`,
`tags`, `aliases`; rebuild `chunks` + `chunks_fts` per note (re-chunk
only — hashes still gate file reads, so unchanged files keep chunks
*and* IDs), and reset vectors coherently (see §6). Until then, treat
`rebuild` as index-only and warn in USAGE near the rebuild line.

## 6. Maintenance log (do not do now)

- Purge `vec_chunks`/`vec_map` rows with no live chunk: post-rebuild the
  adversarial vault showed `vectors: 527` for 264 chunks, Notes showed
  3440 for 1726 — every rebuild doubles dead rows. Candidate: a
  `doctor --fix` step or a rebuild-time purge. Growth is ~12 MB per
  rebuild here; harmless today, unbounded over time.
- Next chunker change: store a `chunker_version` marker in `meta` so
  `doctor` can warn ("index built by chunker N, binary expects M — run
  rebuild") instead of the silent "0 changed notes" seen in §3.
- M4 candidate: per-chunk citation precision (chunk offsets are still
  section-level; an agent quotes a whole section range for a
  single-paragraph hit).

## 7. Commits + hygiene (done)

- `a5a09a0` docs: split into product/history/private+findings, sanitize
  round-2 lessons (renames via `git mv`).
- `c1a8cd1` code: adoption fixes + crowding fixes + CRLF chunking (one
  commit; `store.rs`/`main.rs` shared, splitting not worth it).
- `git grep -n -i -E "BANDAI|PATS|bnpi"`: zero hits except the
  already-reviewed filename meta-references in the crowding handoff move
  table (`audit-pats-real-project.md`, `pats-lessons.md` — labels only,
  no project/repo names, content, or paths). Untracked battery/src files:
  zero hits. `docs/findings/pats-lessons.md` skimmed: counts only.
- Notes repo: nothing to commit (was already clean).

## 8. Live questions (8/8 answered, 0 misses)

- Notes vault (hybrid, installed binary): cutover steps (canonical #2),
  migration rollback (#1), REST conventions (#1), coding-agent start
  prompt (twin #1, canonical #3), AI-slop prevention (#1). Logged in
  `eval/dogfood-log.md` with generic labels only (no vault paths — the
  vault holds project-named notes).
- Docs throwaway copy (init+embed, 8 notes): upgrade binary → USAGE,
  model cache → ci, read-only → opencode. 3/3 rank 1.
- Observation to watch: duplicate-titled twin outranking canonical (#1
  vs #3) — texts differ so collapse stays out; per-note cap kept both.
