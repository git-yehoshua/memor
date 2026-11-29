# Handoff: adoption blockers for existing projects (audit → improve → verify)

Scope was the five small defects from `docs/audit-existing-project-readiness.md`
(BOM, excludes, skipped-file visibility, embed batching, `.memor/` hint).
No `analyze`/reports/scoring, no retrieval/chunking changes, no MCP/UI/packaging
changes, no commits/tags/version bump. The real vault and OpenCode configs were
never touched; all live verification ran in temp dirs or the repo's own eval harness.

## 1. Files changed

| File | What |
|---|---|
| `src/exclude.rs` (new, ~440 lines incl. tests) | `ExcludeSet` (defaults + `.memorignore` + `--exclude`), glob matcher, shared `walk_vault` with `SkippedCounts`/`WalkReport`, fail-closed on walk errors |
| `src/markdown.rs` | BOM strip in `parse_note` + `parse_front_matter`, single-point byte-offset rebase, 4 new unit tests |
| `src/store.rs` | `ScanReport`, `scan_with_excludes`, `purge_excluded` (one tx), `rebuild_with_excludes`, excludes-aware `doctor`, `skipped` in `status`/`Status`, `embed_all` + `vec_pending_count`, removed dead `collect_markdown_files`, 5 new tests |
| `src/watch.rs` | `WatchConfig.exclude`, excludes-aware `is_index_relevant` (+ `.memorignore` triggers rescan), per-pass rule reload, single-pass embed kept, updated + new tests |
| `src/main.rs` | `--exclude` on `init`/`scan`/`watch`/`rebuild`, `--verbose` on `init`/`scan`, skipped report, init git hint, looping `embed` (progress stderr, JSON stdout) |
| `src/lib.rs` | `pub mod exclude;` |
| `docs/USAGE.md` | Adoption paragraph (excludes, skipped report, embed loop, BOM) |
| `eval/adoption-smoke.ps1` (new) | Temp-dir end-to-end: excludes, BOM, purge, single embed, doctor clean (12 checks, all green) |

`eval/results.json` was regenerated once by running `run.ps1` and then reverted
(`git checkout`) — the committed fixture vault's notes were not changed.

## 2. Design decisions

### 2.1 BOM: parse a stripped view, rebase offsets in exactly one place
- `parse_note` strips one leading `\u{FEFF}` up front and works entirely in
  stripped coordinates; the **only** offset emission is the final section-assembly
  loop, where `start_byte`/`end_byte` each get `+ bom_len` (3 or 0). Line numbers
  need no adjustment (a BOM contains no `\n`), so `start_line`/`end_line` are
  correct in both views.
- Consequence: `text` slices stored in chunks exclude the BOM, but cited
  `[start_byte..end_byte]` slices of the **original file** reproduce the section
  (verified: `original[3..end] == stripped[0..]` and the cited line range contains
  the needle — covered by `bom_note_end_to_end_citations_hit_original_bytes`).
- Hashing is untouched: `scan` hashes raw file bytes before parsing, so a
  BOM add/remove by an external editor still registers as a content change.
- `create`/`update` are byte-verbatim (`content.as_bytes()`, no stripping) and
  unchanged. New test `create_update_preserve_bom_bytes` proves a BOM round-trips
  through both. Documented in USAGE: parsing strips in memory only; storage never
  adds or strips.

### 2.2 Exclude semantics (documented in `src/exclude.rs` header + USAGE)
- Defaults at any depth: `node_modules .git target vendor build dist .venv
  __pycache__ .memor`. Directory-name entries match whole path components
  (`build.md` the file does **not** match `build`); case-sensitive (documented).
- `.memorignore` at vault root: one dir name or glob per line, `#` comments,
  blank lines skipped, CRLF + file-level BOM tolerated, unreadable file warns
  and is treated as empty, no negation (`!` is literal), `--exclude` is
  in-memory only.
- Globs (entries containing `/`; leading `/` stripped): `*` = run except `/`,
  `?` = one char except `/`, whole `**` segment = zero+ segments; a glob matching
  an ancestor directory excludes the subtree (`docs/drafts` covers
  `docs/drafts/a/b.md` without `/*`).
- Hidden folders other than `.git`/`.memor` (`.github`, `.claude`, `.cursor`, …)
  stay indexed by default; the USAGE text says to add their names to
  `.memorignore`. No new dependencies (hand-rolled ~40-line matcher).

### 2.3 Already-indexed notes that become excluded: tombstone-free purge, no schema change
- No migration (`SCHEMA_VERSION` stays `"1"`): `purge_excluded` deletes by
  `note_id`/`path` in **one transaction** across `notes, chunks, chunks_fts,
  links` (both directions), `tags, aliases, tombstones, revisions`, plus vectors
  via the existing `remove_note_vectors_tx` helper. Files on disk untouched, no
  tombstone (purged notes stay out of `list --deleted`/`restore`), one
  `excluded_purge` audit row per note, count surfaced as `excluded_purged`.
- Un-exclude → next scan re-indexes as a normal new note (`external_create`).
- Safety: `scan_with_excludes` runs the full walk **first** (`?` before any
  mutation or purge), so an incomplete enumeration can never delete index rows.
  Walk errors come from `walkdir` entry errors; `walk_vault` converts the first
  one into `Err("vault walk failed")`. Tested by `walk_fails_closed_on_missing_root`
  plus structural ordering (the `?` precedes all writes); purge-never-touches-disk
  is asserted in `memorignore_purges_and_unexclude_reindexes`.

### 2.4 Watch
- `is_index_relevant(root, path, excludes)` uses the same matcher; `.memorignore`
  itself always triggers (rules may have changed); watched rules reload every
  reconcile via `ExcludeSet::load(root, &cfg.exclude)`. `watch --embed` stays
  single-pass (`embed_pending` once per save); the MCP/HTTP search path is
  untouched (embeds the query only, never backfills the store).

### 2.5 Embed loop
- CLI `embed` loops `embed_pending(1000)` until it returns 0 or `--limit N`
  (now `Option<usize>`, default unbounded) is consumed; zero-progress break with
  a `stalled` stderr warning (never spins). Progress lines go to **stderr**;
  stdout stays the same JSON shape (`embedded` now = run total). Library helper
  `Store::embed_all(provider, batch, budget)` holds the loop; batch/budget are
  covered by `embed_all_loops_until_nothing_pending` (1101 chunks, batch 500 →
  one call embeds all; budget 30 embeds exactly 30).

## 3. Commands run with results

- `cargo fmt --check` → clean. `cargo clippy --locked --all-targets -- -D warnings` → exit 0, no warnings.
- `cargo test --locked` → **49 passed, 0 failed** (5 new store tests incl. BOM
  end-to-end, purge/re-index, hash/mtime stability; 4 markdown BOM tests; 6
  exclude + 1 watch-matcher tests).
- `cargo test --locked --features embed` → **51 passed, 0 failed** (adds
  `embed_all_loops_until_nothing_pending`; pre-existing embed test untouched).
- `eval/mcp-smoke.ps1` → all green (incl. read-only blocks).
  `eval/http-smoke.ps1` → all green (incl. token checks).
  `eval/run.ps1` → hybrid top-5 **34/34 answerable** retained
  (6+7+5+4+4+8; unanswerable 0/8 by design, behavior not gated); fixture vault
  notes unchanged.
- `eval/adoption-smoke.ps1` (new) → 12/12 PASS.

## 4. Before/after on a throwaway synthetic project

Fixture (`$env:TEMP\memor-verify2`): README, `docs/{setup,keep,bom(BOM)}`,
`node_modules/pkg/r.md`, `.github/c.md`, `note.txt`, `rules.mdc`, empty `.git/`.

| Check | Before (audit build) | After |
|---|---|---|
| `init` notes | would index `node_modules` (audit: 33 notes incl. dep docs) | **5 notes**; `node_modules` absent from `list` |
| `init` output | `vault ready …` only | `+ skipped: 5 (excluded dirs 3, excluded files 0, non-markdown 2 [.mdc 1, .txt 1], symlink 0)` + git hint line (`.git` present, `.memor/` not ignored; print-only, `.gitignore` untouched — verified absent) |
| BOM note | title = whole raw text, sections lost | title `Bom Title`; `search kiwi-123` → `docs/bom.md`, heading `Bom Title`, lines 1–3 verbatim; `read-section` exact |
| `.memorignore` (`.github`) + `scan --verbose` | n/a | `purged 1 newly-excluded…`, `.github/c.md` gone from `list`, file on disk intact, `audit --op excluded_purge` row, verbose lists skipped paths, `doctor ok:true` (excluded paths invisible to both doctor loops) |
| `--exclude docs/keep.md` | n/a | purged from index, file intact; removing the flag re-indexes it (`2 changed`) |
| `embed` runs to clean doctor | 4 runs for 3074 chunks (limit 1000) | **1 run**: `embedded 5/5`, `doctor {"ok": true, "issues": []}` |
| `status` | no skip data | `skipped: {excluded_dirs, excluded_files, symlinks, non_markdown}` (recomputed, no new table) |
| `watch` (live) | n/a | `node_modules` change → no rescan; `.memorignore` edit (`docs`) → rescan + purge (`0 chunks`), `list` empty, `doctor ok:true` |
| `scan` file fidelity | hash/mtime unchanged | re-confirmed: hash + mtime identical across `scan`/`scan --verbose` |

## 5. Report-only answers

- **Does `create`/`update` preserve an existing BOM?** Yes. Both write
  `content.as_bytes()` verbatim and hash the same bytes (`store.rs`
  `create_note`/`update_note` unchanged); nothing adds or strips. Proven by
  `create_update_preserve_bom_bytes` (EF BB BF present after create and after
  update; title parses as `Kept`). Note: `read`/`read_note_text` return the raw
  text **with** the BOM char, so an agent round-trip preserves it automatically.
  (A CLI-level `--content` probe was inconclusive — PowerShell dropped the U+FEFF
  arg before it reached the binary — hence the Rust test as evidence.)
- **Other encoding edges seen:** UTF-16 file → indexed as lossy mojibake
  (`from_utf8_lossy`, no detection), title garbage, ASCII search terms inside
  unfindable (NUL bytes), no crash, no warning. CRLF → fine: title/sections
  correct, snippets keep `\r\n` verbatim, byte offsets and line numbers consistent
  (line mapping keys on `\n`). Neither is handled specially; both out of scope
  (English Markdown-only is the documented boundary). Not touched.

## 6. Anything noticed but not touched

- `--verbose` lists individually visited skips (`.memorignore`, `note.txt`,
  `rules.mdc`) but not files under pruned dirs (never enumerated) — represented
  by the `excluded dirs` count. Deliberate (keeps `.git`/`node_modules` walks cheap).
- `scan`'s `note_count` still counts changed + externally-deleted notes only;
  purges are reported separately (`excluded_purged`), not folded into `changed`.
- `reconcile` print now includes `purged` alongside changed/chunks/embedded.
- `eval/results.json` was regenerated by the verification run and reverted; the
  only remaining diff is the intended file set (`git status`: M USAGE/lib/main/
  markdown/store/watch; new exclude.rs, adoption-smoke.ps1, audit doc). No
  commits, tags, or version bump.
