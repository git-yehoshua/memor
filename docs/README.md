# Memor docs — index and destination rule

## Destination rule

Every deliverable goes to exactly one of:

- **product** (update in place): `USAGE.md`, `DEVELOPMENT.md`, `ci.md`,
  `opencode.md`, `ARCHITECTURE.md`, `STATUS.md`, `vault-protection.md`,
  `CATCHUP.md`, root `README.md`. Live docs memor indexes about itself
  (`CATCHUP-PROMPT.md` is the one product file kept out of the index).
- **`history/`**: a handoff, a superseded backup (`README.old.md`,
  `README.prev.md`), or a round audit kept for provenance. Never updated,
  never indexed.
- **`private/`** (git-ignored): real-project audit detail. Never committed,
  never indexed, never quoted into product or findings docs.

New handoffs from a task go to `history/`. New sanitized lessons go to
`findings/`. When in doubt, keep it out of the index.

## State-delta convention

Every handoff ends with a `## State delta` block holding three lists:

```md
## State delta
- Changed: ...
- Pending (not yet applied / installed / run on real data): ...
- Hazardous: ...
```

Whoever finishes a task copies its block into `CATCHUP.md`, replacing
stale lines instead of appending. `CATCHUP.md` is product: updated in
place, never piling up; handoffs are never edited after the fact.

## Product docs

- `USAGE.md` — daily use: install, keeping the index fresh, troubleshooting.
- `DEVELOPMENT.md` — building, feature flags, tests, verification checklist.
- `ci.md` — what CI runs and how to read a failure.
- `opencode.md` — wiring an OpenCode agent to your vault.
- `ARCHITECTURE.md` — how the pieces fit.
- `STATUS.md` — what works today, with measured numbers.
- `vault-protection.md` — vault git/ignore policy.
- `CATCHUP.md` — rolling current state (updated in place; see convention).

## Other dirs

- `findings/` — sanitized lessons about memor from real-project tests.
  Counts and ratios only; no project, repo, or product names, no paths,
  no quotes.
- `history/` — handoffs and superseded docs. Read-only provenance.
- `private/` — real-project audit detail (git-ignored via root `.gitignore`
  `docs/private/`; excluded from the index via `docs/.memorignore`).
