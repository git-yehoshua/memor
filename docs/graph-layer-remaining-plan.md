# Graph Layer — Remaining Work Plan

- **Status:** Proposed 2026-12-12 (Steps 1–6 shipped; this covers ops + §11 surfaces)
- **Builds on:** `docs/graph-audit-step1.md`, `docs/DEVELOPMENT.md`, the graph-layer
  design decisions.

## Track A — Operational / compliance (do first)

### A1. Reinstall the embed binary (schema-4 build)
- **Why:** the live vault is schema 4; the installed `memor 0844076` is schema 2
  and lacks the graph/link tools. An old binary opening the vault can reset the
  schema marker and will not expose the new layer.
- **Steps**
  1. Stop running `memor` processes (MCP server + `serve`).
  2. `cargo install --path . --features embed --force`.
  3. Verify `memor --version` = current HEAD hash; `status` shows schema 4;
     `doctor` ok; `graph status` prints layers + communities.
  4. Restart OpenCode; confirm MCP lists 18 tools / 8 mutators / 10 read-only.
- **Acceptance:** version matches HEAD; schema stays 4 after status/doctor;
  graph status shows explicit/lexical/semantic + communities.
- **Risk / rollback:** build time; short downtime. Reinstall the previous commit
  to roll back; DB snapshots exist.

### A2. Update the real build-agent deny list
- **Why:** `accept_link` / `reject_link` are new mutators.
- **Steps:** add `memor_accept_link: false` and `memor_reject_link: false` to
  `~/.config/opencode/agents/build.md`; keep `propose_link` allowed.
- **Acceptance:** `opencode debug agent build` shows 8 deny entries.
- **Risk:** project-named servers need their own 8 denies (no wildcard).

### A3. Make the decisions sidecar trackable (D7)
- **Why:** `.memor/` is ignored, so `.memor/link-decisions.jsonl` would not be
  tracked.
- **Steps:** in the vault `.gitignore`, replace `.memor/` with `.memor/*` and add
  `!.memor/link-decisions.jsonl`.
- **Acceptance:** `git check-ignore` shows the DB ignored and the sidecar not;
  DB/backups stay ignored.

## Track B — Design §11 read surfaces

### B1. MCP read tools: `get_related`, `get_communities`, `get_graph`
- Shared store helpers: `related_for`, `communities`, `graph_snapshot`.
- Shapes (bounded; rejected edges excluded):
  - `get_related { path, layers?, limit? }` — neighbors by layer with method,
    confidence, evidence, both revisions; default 20.
  - `get_communities { resolution?, note?, limit? }` — stable id, label, size,
    members; default res1.0.
  - `get_graph { layers?, include_ghosts?, limit? }` — nodes + edges; caps
    500 nodes / 2000 edges.
- **MCP counts:** 18 → 21 tools; read-only 10 → 13; mutators unchanged.
- **Acceptance:** registered; bounded; deterministic; store tests + smoke.

### B2. `memor graph explain <note>`
- Explain connectivity (per-layer neighbors, community memberships, hubs /
  bridges / orphans); `--json` optional; reuses B1 helpers.

### B3 (optional). Layer toggle + community in `/api/graph`
- `?layers=explicit,lexical,semantic`; UI toggle to hide/show semantic edges;
  add `community` (res1.0) to nodes. Extend browser smoke.

## Track C — Debt / follow-ups
- Incremental graph updates (currently full recompute on scan/rebuild).
- Semantic scaling: replace O(chunks²) with per-chunk ANN via `sqlite-vec`.
- Owner review of the 30 proposed pair labels; dogfood graph + UI.
- Refresh stale STATUS measurements/tool counts.

## Order & gates
1. A1 → version/schema/tools gate.
2. A2, A3 → 8 denies; check-ignore gate.
3. B1 `get_related` + `get_communities` (shared helpers).
4. B2 `graph explain`.
5. B1 `get_graph` + count/smoke/doc updates.
6. B3 optional; then C.

Rough effort: A ≈ 30 min; B1 ≈ 1–2 h; B2 ≈ 30–45 min; B3 ≈ 1 h.
