# Audit: memor readiness for an existing project (audit-only)

Date: 2026-11-29 · memor 0.1.0 (`C:\Users\Admin\.cargo\bin\memor.exe`, embed build) · Windows.
No code changed, no commits, no tags. Read-only on the real vault and repo; all writes in temp.

## 0. Setup used

- No `<PROJECT_PATH>` was provided, so a synthetic "existing project" was built at
  `C:\Users\Admin\AppData\Local\Temp\memor-audit-proj` (throwaway copy semantics: the
  real repo at `Personal Projects\memor` and the real vault `Documents\Notes` were never
  used as `--vault`).
- Fixture (33 `.md` files): `README.md`, `AGENTS.md`, `CLAUDE.md`, 24 files under
  `docs/` (incl. 3 ADRs, `setup/architecture/printing/payments`, `troubleshooting`,
  `faq`, `kiosk-mode`, `release-checklist`, 7 `app-notes-*`, `orphan-note`,
  `empty-note`, `no-headings`, `no-frontmatter-bad`, `german-note`, `stale-doc`
  with mtime backdated 400 days, `long-manual.md` with 3020 filler sections + one
  `## Hidden needle` holding `RESET-8871`), near-duplicates `docs/payments-copy.md`
  (≈identical to `payments.md`) and `docs/legacy-payments.md` (stale `30s` vs current
  `45s`), broken links (`architecture.md → docs/nonexistent.md`,
  `troubleshooting.md → docs/ghost-page.md`), `node_modules/somepkg/README.md`,
  dot-folders `.github/CONTRIBUTING.md`, `.claude/skills.md`, `.cursor/rules/svelte.mdc`,
  legacy `.cursorrules`, non-notes `config-notes.txt`, `extra.yaml`, `snippet.mdc`.
- Symlink (`docs/link-to-setup.md`): creation failed on this PC
  (`NewItemSymbolicLinkElevationRequired` — needs admin/Developer Mode). Same skip
  path as memor's own tests (`SKIP: cannot create symlinks`). Symlink behavior below
  is therefore source-verified, not live-verified.
- All commands used the installed embed binary, e.g.
  `memor --vault $base init|scan|status|doctor|validate|list|backlinks|audit|search|embed|read|read-section`.

## 1. Phase 1 — initialization behavior on an existing project

### 1.1 Vault boundary: `--vault <project root>` pollutes the repo unless ignored

- `Vault::open` (`src/vault.rs`) does `create_dir_all(root)` + canonicalize; `Store::open`
  (`src/store.rs`) creates `<root>/.memor/memor.db` (WAL/SHM alongside). Observed:
  `.memor/` + `memor.db` (2.46 MB at init) appear inside the project root.
- memor creates **no** `.gitignore`. `docs/vault-protection.md` tells the user to add
  `.memor/` by hand. The repo's own `.gitignore` ignores `/.memor/` at repo root only —
  a project that adopts memor at its own root must add its own ignore.
- Safe iff the user adds `.memor/` to gitignore before committing. Otherwise the next
  `git add -A` would stage a derived SQLite DB (and trash). See §6: `.memor/` contains
  full note text and must not be committed.

### 1.2 What gets indexed: everything `.md`, no ignores, non-`.md` silently skipped

- Collector (`collect_markdown_files`, `src/store.rs:1577`; watcher `is_index_relevant`,
  `src/watch.rs:31`): recursive `WalkDir`, `follow_links(false)`, skip symlinks, skip
  only paths under `.memor/`, keep extension `.md` case-insensitive. **No ignore file,
  no `--exclude` flag** — `Cmd::Init`/`Cmd::Scan` take no path args (`src/main.rs`);
  grep for `ignore|exclude|node_modules|gitignore` finds no exclusion logic.
- Observed `list --limit 100` = all 33 `.md` files, including:
  `node_modules/somepkg/README.md`, `.github/CONTRIBUTING.md`, `.claude/skills.md`,
  root `AGENTS.md`/`CLAUDE.md`/`README.md`. A real project with `node_modules/`,
  `vendor/`, `target/`, or generated docs gets them indexed with no way to opt out
  except deleting/moving them.
- Silently skipped (not in `list`, no warning in `scan` output): `.cursorrules`,
  `.cursor/rules/svelte.mdc`, `docs/config-notes.txt`, `docs/extra.yaml`,
  `docs/snippet.mdc`. `scan` only `tracing::warn`s on unreadable/locked files; skipped
  extensions are not reported. `doctor` only tracks `.md` (`untracked-file` = on-disk
  `.md` with no catalog row). So context files outside Markdown are invisible to the
  user, which matters for "judge my context setup" (Phase 2): memor never sees them.

### 1.3 Edge-case handling (observed + source)

| Input | Behavior | Reported? |
|---|---|---|
| Huge file (`long-manual.md`, 327 KB / 6045 lines) | No cap, no warning. 3023 chunks (98% of corpus), fully embedded | Silent |
| Near-empty (`docs/empty-note.md`, `# Empty`) | Indexed as 1 chunk (`token_count` 1) | Silent |
| Malformed/unclosed front matter (`no-frontmatter-bad.md`) | `parse_front_matter` returns empty tags/aliases; body still chunked | Silent |
| Duplicate titles (`payments.md` vs `payments-copy.md`, both `Payments`) | No duplicate detection; identical FTS scores crowd results (§3) | Silent |
| Non-English (`german-note.md`) | Indexed normally; retrieved for proper-noun query `DNP DS620A` (FTS rank 4, vector rank 2). Model is `BGE-small-en-v1.5` (English-only per README) — no language detection, no warning | Silent |
| No headings (`no-headings.md`) | Single root section, `level 0`, `heading_path []`, title = first 60 chars of body | Silent |
| Symlinks | Never followed/indexed (`WalkDir` filter + `symlink_metadata` checks); CRUD refuses (`refusing to operate on symlink`); `doctor` emits `kind: symlink, severity: error`; `scan` tombstones the catalog entry (recoverable via `restore`). Live test skipped (no privilege) | Reported (`doctor`, warn logs) |
| UTF-8 BOM | **Bug found (not touched):** BOM at byte 0 breaks first-heading detection in `pulldown-cmark` 0.12 path — files starting with `# …` got `title = full raw text`, no sections (e.g. `AGENTS.md` title was the whole file). Files whose first heading is not at byte 0 (front-matter-first `setup.md`) parsed fine, which is how it was caught (`architecture.md` titled `Overview` instead of `Architecture`). After stripping BOMs and rescanning, all 33 titles correct. Windows editors (PowerShell `Set-Content`, Notepad) write BOM by default, so real projects will hit this | Silent (no error, degraded index) |
| Files with no `.md` extension | Out of scope by design (`vault.resolve` + `check_rel` reject non-`.md`) | By design, but silent at scan |

### 1.4 Cost on the copy

- `init`: 33 notes, 3066→3074 chunks (pre/post BOM strip), **~0.25 s wall**, DB 2.46 MB.
- `status` after clean rescan: 33 notes / 3074 chunks / 66 revisions / 11 links / DB 3.3 MB.
- `embed` (default `--limit 1000` per invocation; 4 runs needed): ≈9.5 s per 1000 chunks,
  **≈33 s total** for 3074 chunks; DB 3.3 → **9.2 MB** (≈6 MB vectors). `doctor` clean
  only after the 4th run (before that: `vectors-pending` warn).
- Chunk shape (SQL): tokens `count 3074, sum 79215, avg ≈26, min 1, max 50`
  (`token_count = bytes/4`); per-note chunks top = `long-manual.md: 3023`, next =
  `setup.md: 5`; heading-depth `{1: 33, 2: 3040, 0: 1}`; front-matter coverage = 1 of 33
  notes (`setup.md`: `kiosk, setup`); FTS rows = chunks (3074/3074).

### 1.5 `init`/`scan` do not modify project files

- Hash + mtime of `docs/setup.md` identical before/after `scan`. Only `.memor/` is
  written (DB + WAL/SHM, trash on deletes). Second `scan` = `0 changed notes` (idempotent).

## 2. Phase 2 — what analysis exists today

| Question | Status | Evidence |
|---|---|---|
| Corpus size/shape (notes, chunks, token dist, longest/shortest, heading depth, front-matter coverage) | **Partially answerable** | `status` gives notes/chunks/revisions/deleted/links/db_size/schema. Everything else needs raw SQL (`chunks.token_count`, `GROUP BY note_id`, `heading_path` JSON, `tags`/`aliases` tables) — no CLI aggregation. Longest/shortest, depth histogram, FM coverage are computable but not surfaced |
| Redundancy (near-duplicate docs/chunks) | **Partially** | No duplicate command. Proxy: identical FTS scores (`payments.md` = `payments-copy.md` = 35.868) and vector neighbors. No threshold, no report |
| Fragmentation (orphans, broken links, clusters) | **Partially** | `backlinks <path>` works per-note (orphan returns `[]`, verified). But: broken destinations are stored in `links` with **no** dangling-link command (found 2 only via SQL: `→ docs/nonexistent.md`, `→ docs/ghost-page.md`); orphan scan needs N+1 calls; no cluster/component view |
| Staleness (mtime / git age, untouched-N-days) | **Not answerable** | No `mtime` read anywhere (grep: only `symlink_metadata`); `updated_at` = scan time (`Utc::now`); no git integration. The 400-day-old `stale-doc.md` is indistinguishable from fresh docs in every command |
| Bloat vs gap (too much vs incomplete) | **Partially / No** | Bloat proxies exist (size, chunk counts, dup scores). Gaps are **not detectable**: no topic model, no question set, no "expected topics" input. Retrieval success on user queries is the only gap signal, and it is a proxy |
| Context-tool judgment (AGENTS.md / CLAUDE.md / `.cursor/rules` / memory-bank) | **Not answerable** | Zero code references to `AGENTS|CLAUDE|cursor|memory-bank`. Such files are plain notes; `.mdc`/`.cursorrules`/`.txt`/`.yaml` are never indexed, so the bulk of cursor-style config is invisible |
| `doctor`/`validate` on content quality | **No — consistency only** | 7 kinds (`src/store.rs:1377`): `missing-file, untracked-file, symlink, fts-drift, trash-missing, unrecoverable-delete, vectors-pending`. All are file-vs-index-vs-FTS-vs-vectors-vs-trash checks. Nothing judges correctness, duplication, staleness, readability |

## 3. Phase 3 — retrieval probes on the messy copy (15 questions)

Modes: `--mode fts | vector | hybrid` (hybrid = RRF fuse, `k=60`, `take(limit)`).
Limit 5 throughout. Citation = file + heading path + line range + `<mark>` snippet.

| # | Question (kind) | FTS top-5 correct? | Vector top-5 correct? | Hybrid top-5 correct? | Section / faithfulness / notes |
|---|---|---|---|---|---|
| 1 | `DNP DS620A` (exact term) | ✅ `adr-002` 1st, correct section | ✅ `adr-002` 1st | ✅ `adr-002` 1st, `sources [fts,vector]` | Snippets word-faithful with `<mark>` |
| 2 | `E-4711` (error string) | ✅ only hit, `Troubleshooting › Printer jam` | (not run; exact-id path covered by 1/9) | ✅ | Identifier queries are FTS's strength |
| 3 | `Stripe Terminal reader on COM4` (exact phrase) | ✅ `payments-copy` = `payments.md` tied 1st | — | — | Duplicates tie and crowd out diversity (see 8/10) |
| 4 | idle-reset paraphrase (`how long before the kiosk resets when idle`) | ⚠️ correct `faq › How long is idle reset?` 2nd; 1st is wrong `AGENTS.md` (stopword-diluted multi-term) | ❌ top-5 all `long-manual` filler sections | ⚠️ 1st wrong (`AGENTS.md`), correct 3rd | **Long-doc dilution**: 3023 near-identical filler chunks drown the 1 correct chunk in vector mode |
| 5 | `how long are photos kept` (paraphrase) | ✅ `app-notes-03 › Storage` 1st | — | — | Paraphrase works when the long doc doesn't dominate |
| 6 | printer+paper+queue-depth (cross-doc) | ✅ `architecture › Printing` 1st, `setup › Printer` 2nd, `printing` 3rd/4th | — | — | Multi-hop synthesis retrievable; agent must still join |
| 7 | `printer jam front panel` (heading-specific) | ✅ `Troubleshooting › Printer jam` 1st | — | — | `read-section "docs/setup.md" "Printer"` also exact |
| 8 | payment timeout (stale-vs-current: current `45s` vs stale `30s`) | ⚠️ current docs 1st/2nd but stale `legacy-payments` 3rd and stale `stale-doc` retrievable | ❌ **stale `legacy-payments` ranked 1st** | ❌ stale 1st (`sources [fts,vector]`) | No recency/mtime signal; vector prefers the stale wording. System cannot tell superseded from current |
| 9 | `RESET-8871` (needle in 3000-section doc) | ✅ `long-manual › Hidden needle` 1st | ❌ needle **not in top-5** (5 wrong filler sections) | ✅ needle 2nd (rescued by FTS) | Exact codes need FTS; pure-vector fails on long-doc dilution |
| 10 | reader timeout retries (duplicate-heavy) | ✅ all three variants top-5 | — | — | Near-duplicates consume 3 of 5 slots |
| 11 | `Why Tauri over Electron` (ADR) | ✅ `adr-001` 1st | ✅ `adr-001` 1st | ✅ `adr-001` 1st, corroborated | Clean win |
| U1 | refund policy for gift cards (**unanswerable**) | ❌ returns 4 neighbors (`payments*`, `orphan-note`) | ❌ returns 5 neighbors | ❌ returns neighbors | No "not found"; ranked neighbors presented as hits |
| U2 | CEO of printer vendor (**unanswerable**) | ❌ 5 neighbors | — | — | Same |
| U3 | `quantum entanglement photon calibration` (**unanswerable**) | ✅ empty (`[]`) — only because no token matches | ❌ 5 neighbors (`adr-001`, `architecture`, …) | ❌ 5 neighbors (vector-backed) | FTS emptiness is accidental (vocab gap), not a cutoff; any vector participation guarantees non-empty |
| U4 | nightly sync job timeout (**unanswerable** here) | ❌ 5 neighbors | ❌ 5 neighbors incl. `long-manual` filler | ❌ neighbors | Same; `STATUS.md` limitation 6 confirmed live |

Snippet faithfulness: all checked snippets are verbatim source slices (`<mark>` wraps query
terms in FTS; vector snippets are `bound_snippet(text, 800)` verbatim). No hallucinated
citations observed. `E-4711`/`RESET-8871` snippets exact.

## 4. Phase 4 — gap analysis and verdicts

| Capability an existing-project user needs | Status | Evidence |
|---|---|---|
| Init without touching docs | **Ready** | Hash/mtime unchanged; writes confined to `.memor/` |
| Adopt without repo pollution | **Partial** | `.memor/` in project root, no auto-gitignore; user must add it (documented only in `vault-protection.md`) |
| Keep `node_modules/`/build output out of the index | **Missing** | No ignore file, no `--exclude`; `node_modules` `.md` indexed |
| See non-`.md` context setup (`.mdc`, `.cursorrules`, `.txt`, `.yaml`) | **Missing** | Silently skipped; invisible to every command |
| Corpus shape report (size, depth, FM coverage, longest/shortest) | **Partial** | Raw data in SQLite; `status`/`list` surface a fraction; no aggregation command |
| Duplicate report | **Partial** | Measurable by hand (scores/vectors); no command |
| Orphan / broken-link / cluster report | **Partial** | `backlinks` per-note; no dangling-link or orphan-sweep command |
| Stale-doc report | **Missing** | No mtime/git; `updated_at` is scan time |
| Gap (missing-topic) report | **Missing** | No topic model or question set; retrieval success is only a proxy |
| Context-tool evaluation (which convention, is it good) | **Missing** | No detection code at all; expected answer confirmed: no |
| `doctor`/`validate` as quality gate | **Partial** | Consistency gate only; passes on a corpus that is duplicated, stale, and broken-linked (observed: `validate ok` on this fixture) |
| Exact/identifier/heading/cross-doc search | **Ready** | 6/6 such probes correct in top-5, faithful citations |
| Paraphrase search on normal-size corpus | **Ready-ish** | Works except when drowned by a giant doc |
| Paraphrase search with a giant doc in corpus | **Partial** | Long-doc dilution observed (Q4 vector fail, Q9 vector fail) |
| Stale-vs-current resolution | **Missing** | Stale wins on vector; hybrid follows; no recency signal |
| Honest "not found" for unanswerable | **Missing** | Neighbors returned by design; cutoff explicitly deferred (`STATUS.md` L6) |

### Verdicts

- **(a) Search & retrieval over existing docs: ready with known failure modes.** Exact
  terms, identifiers, headings, ADRs, cross-doc joins work with faithful citations.
  Paraphrase works until a very long doc dilutes vectors; stale-vs-current is
  unresolved; unanswerables return neighbors, never silence.
- **(b) Safe adoption with no project pollution: partial.** Indexing itself is
  non-destructive, but `.memor/` lands in the project root with no gitignore assist,
  and there is no path exclusion — `node_modules/` etc. will be indexed on day one.
- **(c) Automatic quality analysis of docs: not ready.** memor measures structure,
  size, duplication proxies, link edges, and retrieval success. It does not judge
  whether docs are correct, current, complete, or well-written — and `doctor` passing
  must not be read as "docs are good."
- **(d) Judging the existing context tool: not ready (by design so far).** No
  detection or evaluation of AGENTS.md/CLAUDE.md/`.cursor/rules`/memory-bank exists;
  non-Markdown rules are not even indexed.

### Proxy vs real quality judgment — where the line is

- Proxy (measurable today): note/chunk/token counts, longest/shortest, heading depth,
  front-matter coverage, exact-duplicate scores, orphan edges (per-note), broken edges
  (SQL only), retrieval hit-rate on a question set.
- Real judgment (not measurable): is a doc *correct*, *current*, *complete*,
  *non-redundant in meaning*, *well-structured for agents*. Staleness needs mtime/git;
  completeness needs an expected-topic list; correctness needs human or external ground
  truth. `memor analyze` (§5) must stay on the proxy side of this line and label it.

## 5. Phase 5 — design-only proposal: `memor analyze` (no implementation)

Read-only, offline, Markdown-only, English-only heuristics; `.memor/` data rebuildable.
New subcommand (or `doctor --report`): prints one Markdown/JSON report, exit 0 with
`ok: false`-style summary — never a quality "pass/fail," only flagged lists with reasons.

### Sections and computation (all from existing `memor.db` + file sizes, no new index)

1. **Corpus shape** — from `status` + SQL: notes, chunks, total/avg/min/max tokens
   (`token_count`), top-10 longest/shortest notes by chunks, heading-depth histogram
   (`heading_path` JSON length), front-matter coverage (`tags`/`aliases` counts).
2. **Bloat signals** — `long-manual` rule: notes with chunks > 10× median (defensible:
   relative, not absolute); largest files by bytes; chunks-per-note outlier list.
3. **Duplication suspects** — exact stage: `content_hash` collisions + pairwise chunk-text
   equality (cheap, exact). Near-dup stage: same title + FTS mutual top-3 (bounded: only
   titles colliding or top-N longest). No new vector index needed: reuse `vec_chunks`
   cosine only for the exact-suspect pairs (bounded pairs, not N²).
4. **Fragmentation** — orphans: notes with zero inbound `links` (excluding
   `README/AGENTS/CLAUDE` entry points — a guess, labeled as such); broken links:
   `links.dest_path NOT IN notes.path` (currently SQL-only — surface it); entry-point
   clusters: BFS over link edges, report components with no path to root notes.
5. **Staleness: explicitly degraded** — memor has no mtime/git today, so report
   "staleness unknown" + contradiction suspects instead: same heading/text with
   different numbers (e.g. `30s` vs `45s` regex `\d+\s*s`) co-occurring across notes.
   Label as heuristic, not truth. (Real mtime/git support = separate feature, medium.)
6. **Context-tool inventory (no judgment)** — list which of `AGENTS.md`, `CLAUDE.md`,
   `.cursor/rules/**`, `.github/**`, `.claude/**`, `memory-bank/**`, `docs/adr/**` exist
   and whether each is indexed (`.md`) or skipped (`.mdc`/extensionless) — pure
   inventory, with the sentence "memor does not evaluate these conventions."

### Thresholds: defensible vs guesses (label every threshold in output)

- Defensible (relative): chunk outlier > 10× median; duplicate = byte-identical hash;
  broken = dest not in note set; orphan = zero inbound edges.
- Guess (must be labeled): "long doc" absolute line counts; contradiction regexes;
  entry-point set; any quality grade. Keep guesses out of v1 or mark `heuristic:`.

### Flag vocabulary

- `bloated`: outlier size/chunks (relative rule above), never "too much writing."
- `fragmented`: orphan / broken-link / disconnected component (all structural).
- `stale`: **do not emit** until mtime/git lands; today emit `contradiction-suspect`
  (two docs, same fact-shape, different values) + `staleness-unknown`.
- `duplicated`: `exact-duplicate` (hash) vs `near-duplicate-suspect` (title+retrieval),
  never "redundant" (that word implies a judgment).

### What stays human judgment (print as footer)

Correctness, currency, completeness, whether duplication is intentional (e.g. generated
mirror), whether an orphan should be linked or deleted, whether a context convention
is good. The report ends: "Review each flag; memor cannot tell good duplication
(intentional mirrors) from bad, nor current truth from outdated."

### Effort (S < 1 day, M 2–5 days, L > 1 week, embed-build test included)

- Shape aggregation (SQL + print): **S**.
- Broken-link + orphan + component report (existing tables): **S**.
- Exact-duplicate via `content_hash`/chunk equality: **S**.
- Near-dup suspects via title + mutual FTS (bounded): **M**.
- Contradiction-suspect number-diff heuristic: **M** (regex + pairing, needs eval).
- mtime/git staleness (new data capture in scan): **M** (schema + backfill semantics).
- Full N² vector similarity matrix: **L** (avoid; bounded-pairs only).
- Context-tool evaluator: **L / out of scope** (needs product decision, not just code).

### Cheapest three with the most signal for a new user

1. **Broken-link + orphan + shape report (S)** — turns today's SQL-only answers into
   the "is my docs graph healthy" page; directly answers fragmentation.
2. **Exact-duplicate + largest-file outliers (S)** — catches the `node_modules`-scale
   accidents and copy-paste mirrors on day one.
3. **Index-vs-project inventory (S)** — "33 notes indexed, N `.md` under
   `node_modules/`, M context files skipped (`.mdc`, `.txt`, …), `.memor/` ignored?
   yes/no" — the single screen that prevents the two adoption footguns (§1.1–1.2).

## 6. Report-only answers

- **Exclude paths?** No. No ignore file, no CLI flag (source + live: `node_modules`
  indexed). Workaround today: point `--vault` at a docs subfolder instead of the
  project root (loses root `AGENTS.md`/`README.md`), or remove generated dirs first.
- **Is `.memor/` safe to commit?** No. It contains full note content (`chunks.text`,
  `chunks_fts` incl. content tables, `.memor/trash/*.md`) plus vectors — a content
  leak if pushed — and it is rebuildable (`rebuild` from Markdown). Must be ignored
  (`.memor/`), per `docs/vault-protection.md`. Observed trash/DB under temp `.memor/`.
- **What does an agent see on a large corpus?** Bounded lists, unbounded reads:
  CLI `search` capped at 50 (`limit.min(50)`), MCP `search` default 10 / max 50;
  `list`/`audit` max 1000; snippets cut to 800 chars (`bound_snippet`); MCP `read`
  default 20k / max 100k chars; **CLI `read` unbounded** (315 KB `long-manual.md`
  printed whole); HTTP body cap 1 MiB. On this fixture a broad query (`kiosk`) fills
  the cap with 50 hits dominated by filler chunks — agents need tight limits and
  heading-specific follow-ups (`read-section`) to stay useful.

## 7. Noticed but not touched

- BOM-at-byte-0 heading bug (§1.3); title fallback (`first H1 else first section`) masks
  it as plausible-but-wrong titles.
- FTS multi-term stopword filtering (`sanitize_fts_query`, `src/store.rs:1604`): single
  terms never filtered, multi-term drops stopwords — explains Q4's wrong rank-1.
- `quantum…` → FTS `[]` is a vocab accident, not a not-found signal; any vector leg
  makes hybrid non-empty.
- Exact-code queries (`RESET-8871`) fail on pure vector — hybrid's FTS leg is load-bearing.
- `validate` passes on a corpus with duplicates, stale contradictions, broken links, and
  an unindexed `node_modules` — it must never be presented as docs-health.
- No PROJECT_PATH was supplied; synthetic fixture used. Temp dir
  (`memor-audit-proj`, `memor-embed-probe`, `chk.py`) left for inspection; original
  repo, real vault, and OpenCode configs untouched. No commits/tags/version changes.
