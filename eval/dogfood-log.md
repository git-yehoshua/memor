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
