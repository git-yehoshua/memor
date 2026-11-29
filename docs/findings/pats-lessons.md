# Lessons about memor from a real two-repo project (sanitized)

About memor only: what memor did on a real two-repo project of 816 notes and
10937 chunks, and what that implies for retrieval. No project, repo, or
product names; no paths beyond generic roles; no quotes. Counts and ratios
only, written fresh from the numbers.

## Corpus shape

- 816 notes, 10937 chunks: init 19.9 s, DB 52.2 MB final (40.0 MB
  pre-vectors, vectors about +12 MB). One `embed` pass did not finish inside
  10 minutes (3800/10937); the loop completes on its own, total about
  33 minutes on this box.
- One session-log file holds 1373 chunks: 12.6% of all chunks, 293695 chunk
  tokens (13.5% of all chunk tokens). Next largest: 144, 139, 136, 130.
  Chunk tokens: min 0, p10 30, median 131, p90 394, max 6033, mean 199.7.
- 8 files exceed 100 KB. 246 duplicate titles. 56 exact-duplicate file
  groups plus 189 same-name/different-revision pairs. 22 of 235 resolved
  internal link destinations are broken, including machine-absolute paths
  and renamed-target drift.
- 68% of notes live in two dot-folders (302 + 252 notes). Default excludes
  avoided 4531 non-project markdown files before indexing. Skipped report at
  init: 2010 skipped (excluded dirs 3, excluded files 1, non-markdown 2006:
  964 + 491 build sources, 126 images, 106 data files, 77 SQL, 242 other).
- 16 of 816 notes carry front matter; 1 file has a leading BOM; 0 empty,
  0 zero-chunk, 0 heading-less notes. API surface in YAML/JSON data files
  and two `.docx` briefs is invisible to memor by design (Markdown only).

## Retrieval behavior

- Strong legs: heading queries and distinctive lexical queries (error
  codes, endpoint names, runbook phrases) rank 1 in FTS, vector, and
  hybrid alike.
- Crowding: a designated current file with a one-token exact identifier in
  a ~25-line pointer file missed the top 50 in all modes while a 46 KB
  principle document sharing the token ranked 2–8. A paraphrase probe for
  role names missed the top 50 in all modes while the stale mirror twin
  ranked 1 (a wrong answer on top). A stale-vs-current pair resolved only
  via FTS rank 10 / hybrid rank 20, absent from vector top 50.
- Long-file dilution: the 12.6% session log floods top-50 lists; a probe
  whose canonical chunks sit in that log needed rank 6 in FTS behind a
  plan document.
- Hybrid vs single leg: hybrid sometimes ranks below its best leg (cases
  where FTS put the answer at 2, 10, or 12 and hybrid put it at 8, 20,
  or 22–28). Recorded, not tuned.
- Unanswerable probes (5): all modes return confident neighbors (10 hits
  each in FTS); no score gap or flag distinguishes "no answer" from
  "answer". The agent layer is instructed to say "not found" on thin
  evidence; memor itself does not abstain.
- Scoping to one repo helped marginally (one probe 2→1) but did not fix
  mirror crowding: the mirror lives inside the repo.

## Implications and improvements

- Per-note result cap (at most 2 chunks per note in top-k) and
  identical-chunk collapse (exact text hash, surviving hit lists folded
  paths): **fixed here**.
- Skipped report names the excluded dirs instead of bare counts; `embed`
  progress shows an ETA; README states YAML, JSON, and `.docx` files are
  not searchable: **fixed here**.
- Hybrid-vs-best-leg fusion behavior: **log and wait** (needs product/UX
  policy and bigger-vault measurement, not a tuning guess).
- No abstention signal on unanswerables: **log and wait** (same reason).
- Long-tail dilution via session-log roll-up / per-repo scoping / ignore
  conventions: **log and wait** (repo hygiene + conventions, revisit with
  rerank or chunk-budget work in M4).
- Duplicate titles, exact-duplicate files, broken links, top-share-by-chunks,
  chunk-token stats, and file-age/git-divergence signals: **build in memor
  report** (all computable from existing tables; near-duplicate similarity
  stays out until a report supports it).
