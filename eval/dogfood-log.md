# Dogfood log — retrieval misses (2–4 weeks)

Copy one block per miss. A miss = you expected a note/section and did not
get it in the top results, or you got a confident-looking answer built on
thin evidence. Log it the same day; patterns matter more than single cases.

```md
## 2026-XX-XX — <short query label>

- date: 2026-XX-XX
- query: <exact text you searched / asked>
- expected note/section: <vault-relative path + heading, e.g. projects/garden.md # Roses>
- what came back: <top 3 hits with paths, or "no useful hit">
- suspected cause (pick one): chunking / ranking / junk-as-answer / extraction / other
- notes: <one line: why you think so, what would have fixed it>
```

## Day 1 — setup + ingest (2026-11-28)

Vault: 2 starters → 71 notes (batch 2: 6-file second-brain cluster,
batch 3: 63 remaining Downloads files). Index: 1714 chunks, 1714 vectors,
`doctor`/`validate` clean. `watch --embed` running (pid via WMI, log in
`%TEMP%\memor-watch.log`). Vault git: `main` @ `d5413d3`.
No off-machine copy — dropped by decision, out of scope.

## 2026-11-28 — welcome search timeouts (tool failure, resolved)

- date: 2026-11-28
- query: `welcome` (limit 3, via `memor-ro_search` in build sessions)
- expected note/section: `notes/welcome.md` # Welcome to your vault
- what came back: `MCP error -32001: Request timed out` ×4 over two days
  (2 attempts day 1, 2 retries day 2); meanwhile `memor-ro_status` worked
  and direct stdio `tools/call search` on the same vault returned in
  ~0.7 s with `welcome.md` top hit (hybrid fts+vector)
- suspected cause (pick one): other
- notes: cold per-process ~66 MB BGE model download — fastembed 7.8
  defaults the cache to cwd-relative `.fastembed_cache`
  (`FASTEMBED_CACHE_DIR` unset), so every opencode-spawned server
  (cwd = session dir) re-downloaded instead of hitting the warmed
  `memor/.fastembed_cache`; two servers racing + opencode MCP timeout =
  `-32001`. A killed retry even left a stray 53 MB partial
  `Personal Projects/.fastembed_cache` (removed). Fix (config only):
  seeded `C:\Users\Admin\.cache\fastembed` from the warmed cache, set
  `FASTEMBED_CACHE_DIR` in both `memor`/`memor-ro` entries'
  `"environment"` (V1 honors it — shell had no such var when the retry
  succeeded) plus `setx` for future shells/CLI use. Retry from build
  session then returned `notes/welcome.md` ×2 + `notes/inbox.md`, no
  timeout raise needed. Follow-up: no stray `.fastembed_cache` dirs
  have reappeared; if timeouts return, check that env var first.

## 2026-11-29 — post-fix verification probes (no misses)

Vault `Documents\Notes` (71 notes, restored DB — see rebuild-safety
handoff): 5/5 answered in hybrid top-3, all citations faithful.
- cutover steps → stage catalog #1, cutover runbook #2–3 (canonical
  second; related overview first — ranking note, not a miss).
- migration rollback → troubleshooting/rollback note #1–2.
- REST naming conventions → endpoint-standards note #1–2.
- coding-agent start prompt → duplicate-titled twin #1, canonical #3
  (same-name crowding visible live; collapse does not apply — texts
  differ — per-note cap kept both).
- AI-slop prevention → research report #1–2.
Docs throwaway copy (8 notes): upgrade binary → USAGE upgrade section;
model cache → ci Model cache; read-only → opencode §1b. 3/3 rank 1.
Zero misses to log; twin-first (Q4) and canonical-second (Q1) are the
two ranking observations to watch.

## 2026-12-01 — env-map conflict (work docs vault, 270 notes)

- date: 2026-12-01
- query: `<server-IP string> (exact identifier)`
- expected note/section: runbook env table (IP → UAT) + deploy runbook env row
- what came back: rank 1 env-map doc maps the same IP to the wrong
  environment (dev row); runbook rows lower. FTS+vector 0.028 vs vector 0.016.
- suspected cause (pick one): other (cross-doc conflict, one source stale)
- notes: rank-1-faithful is wrong here; needs conflict surfacing, not ranking.

## 2026-12-01 — stale verdict diluted (work docs vault, 270 notes)

- date: 2026-12-01
- query: `localStorage release snapshots planning execution alignment STALE`
- expected note/section: decision register row marking the pattern STALE
  (not an API contract)
- what came back: top 3 are mechanics/boundary docs describing the pattern
  with no verdict; authority row absent. Follow-up identifier query ranks the
  authority row 4th (FTS) under vector-only noise.
- suspected cause (pick one): ranking (long-file dilution, 230-chunk note)
- notes: agent must run the identifier follow-up + direct read before
  asserting; never cite mechanics docs for the verdict.

## 2026-12-01 — plan outranks decision (work docs vault, 270 notes)

- date: 2026-12-01
- query: `batch-identity ideal implemented new code at piece-finished boundary`
- expected note/section: decision register (design-only, deliberately
  deferred) over the recommendation plan
- what came back: plan ranks 1–2, decision 3rd (all FTS+vector ~0.031).
- suspected cause (pick one): ranking
- notes: agent must state the decision constraint, not the plan language.

## Cause guide

- **chunking**: right note found but wrong section, or answer spans a
  heading/code-block boundary that got split.
- **ranking**: right note exists but buried below unrelated hits; FTS vs
  vector disagreement (check with `memor search` vs `--mode fts`).
- **junk-as-answer**: unanswerable question returned ranked neighbors that
  look like an answer; the Notes agent should have said "not found".
- **extraction**: note text itself parsed badly (tables, code blocks,
  front matter, links) — cite the raw lines.
- **other**: anything else (stale index? forgot `memor scan`? typo?
  vault path confusion?).

## Weekly rollup (optional, 5 min)

- total queries: ~
- misses logged: ~
- repeat offenders (same note / same cause 2+ times): ~
- candidate for M4 tuning: yes / no + one-line reason
