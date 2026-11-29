# Memor catch-up

Rolling state of the project for someone (or some agent) who has been away.
Updated in place — history lives in `docs/history/`, this file holds now.

## Now

Done and verified:
- Rebuild preserves identity: Notes vault 71/71 UUIDs, tombstone intact,
  audit +1 exactly, doctor clean. Last verified 2026-11-29
  (handoff-apply-rebuild).
- CRLF chunking, crowding cap/collapse, adoption fixes: unit + battery
  green, installed. Last verified 2026-11-29 (handoff-rebuild-fix).
- Docs split (product/history/private/findings) committed; PATS lessons
  sanitized. Last verified 2026-11-29 (handoff-crowding-and-docs).
- 34/34 eval gate, all smokes green. Last verified 2026-11-29
  (handoff-rebuild-fix). Installed binary built from 55c2dd5.

Done but NOT applied:
- Version-hash build (`--version` shows the commit): implemented here,
  install scheduled after this change set.

Not started: memor report, vec purge / `doctor --fix`, per-chunk
precision, fusion tuning, abstention, branding/interface, release lift.

## Since last review

- 2026-11-29: rebuild rolled out to Notes (71/71 IDs, +1 audit row).
- 2026-11-29: chunker treats CRLF like LF; battery + round-trip tests.
- 2026-11-29: per-note cap (2) + exact-only collapse, battery 51/51.
- 2026-11-29: adoption fixes (excludes, BOM, skipped names, embed ETA).
- 2026-11-28/29: docs split; PATS audit to git-ignored `docs/private/`.

## Hazards

- A pre-fix binary's `rebuild` wipes UUIDs/revisions/tombstones; check
  the `--version` hash before trusting a rebuild.
- Trash is not versioned; snapshots and `Backups/` are local only —
  the vault has no off-machine copy.
- The docs vault has no watcher: `scan` + `embed` after edits.
- Unanswerable questions return confident neighbors; the agent layer
  must say "not found" on thin evidence (no abstention in memor).
- Mirror crowding is repo hygiene (`.memorignore` dead worktrees).
- Rebuild output prints scan-stage counts; snapshot filenames are UTC.

## Decisions

- Dropped the second read-only server (memor-ro) on 2026-11-29: one full
  MCP server plus the coding agent's 5-mutator deny list is simpler and
  was verified live; `--read-only` stays in code for future clients.
- Identical-chunk collapse is exact-only (2026-11-29): no similarity or
  staleness judgment until a report supports it.
- Rebuild snapshots first and preserves identity (2026-11-29): Markdown
  is canonical, history is not derivable; no `--reset-identity` flag.
- No rerank/fusion tuning while the 34/34 gate holds (measured, not felt).
- Release embargo: no tags, version bumps, or releases (your call).

## Next

1. Reinstall (commit first, then stop watch, install, restart watch):
   puts the hash in `--version` so staleness is visible.
2. Dogfood a couple of weeks, logging misses in `eval/dogfood-log.md`:
   real-use evidence before any tuning.
3. Then decide based on the log.
4. Candidates, only if the log shows need: memor report, vec purge /
   `doctor --fix`, per-chunk citation precision, fusion tuning,
   abstention.

## Last updated

2026-11-29 (HEAD 6502aff at writing; docs-only commits may follow).
