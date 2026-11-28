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
`%TEMP%\memor-watch.log`). Vault git: `main` @ `d5413d3`, mirror
`~/.local/share/memor/vault.git` pushed (same-disk interim — NOT
off-machine; still need a private remote or synced folder).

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

## Cause guide

- **chunking**: right note found but wrong section, or answer spans a
  heading/code-block boundary that got split.
- **ranking**: right note exists but buried below unrelated hits; FTS vs
  vector disagreement (check with `brain search` vs `--mode fts`).
- **junk-as-answer**: unanswerable question returned ranked neighbors that
  look like an answer; the Notes agent should have said "not found".
- **extraction**: note text itself parsed badly (tables, code blocks,
  front matter, links) — cite the raw lines.
- **other**: anything else (stale index? forgot `brain scan`? typo?
  vault path confusion?).

## Weekly rollup (optional, 5 min)

- total queries: ~
- misses logged: ~
- repeat offenders (same note / same cause 2+ times): ~
- candidate for M4 tuning: yes / no + one-line reason
