# Handoff: stable per-user default for the embedding model cache

Date: 2026-11-30 · memor 0.1.0 (embed build) · Windows.
Phase 1 (audit-only) approved; Phases 2+3 executed below. No commits,
tags, or version bump. Real vaults, the shared cache (read-only use),
global opencode config, and the repo's own `.fastembed_cache` stray were
not touched. Throwaway vaults lived in `$env:TEMP` and were deleted.

## Findings (Phase 1)

- **Resolution (fastembed 7.8.0, memor set nothing):** `common.rs:47-50`
  `get_cache_dir()` = `FASTEMBED_CACHE_DIR` else cwd-relative
  `./.fastembed_cache`; `TextInitOptions::new` uses it unless the caller
  passes `with_cache_dir` (memor never did); `pull_from_hf`
  (`common.rs:364-383`) lets non-empty `HF_HOME` replace that dir
  entirely. Effective order was `HF_HOME > FASTEMBED_CACHE_DIR >
  ./​.fastembed_cache (process cwd)`. `XDG_CACHE_HOME` is never read.
- **Repro:** throwaway vault + `memor embed` with both vars unset and cwd
  = fake project folder → stray `proj\.fastembed_cache\models--…\blobs\*.lock
  + *.part` (5.7 MB after ~30 s, growing to ~64 MB); vault clean. The
  stray follows the **process cwd, not `--vault`**.
- **Shared cache:** `%USERPROFILE%\.cache\fastembed` =
  `C:\Users\Admin\.cache\fastembed`, **134,358,406 B ≈ 128.1 MiB, 22
  files** (hf-hub blob+snapshot layout; on-disk payload ≈ 64 MB).
  Repo stray `.\.fastembed_cache`: 67,179,203 B ≈ 64.1 MB, 11 files.
- **Offline error (pre-fix):** `init BGE-small-en-v1.5 via fastembed /
  Failed to retrieve model file 'model_optimized.onnx' / …os error
  10061` — names the file, **not** the cache path.
- **Entry points (all via `BgeSmallEmbedder::load`):** `main.rs` embed
  (253), `search --mode vector` (621), hybrid fallback (635);
  `mcp.rs` warm spawn (63) + per-call fallback (559); `watch.rs` warm
  (88); `service.rs` via `with_warm_embedder` (162).

## Empty-`HF_HOME`: upstream behavior + handling

- **Upstream (verified live with the pre-fix installed binary):** Rust
  `Command::env("HF_HOME", "")` spawns a child with a *truly*-empty
  `HF_HOME` (shells can't do this — `$env:X=''` and .NET both delete the
  var; an opencode MCP entry with `"HF_HOME": ""` can). fastembed maps it
  to `PathBuf::from("")`, and `hf-hub 0.5.0 Cache::new("")` joins it into
  **cwd-relative `models--Qdrant--bge-small-en-v1.5-onnx-Q\blobs\`**
  (observed in TEMP cwd, not even under `.fastembed_cache`) — worse than
  the known stray.
- **Handling (cheap):** memor treats empty as missing in its own resolver
  AND strips present-but-empty `FASTEMBED_CACHE_DIR`/`HF_HOME` before
  fastembed reads them (`sanitize_empty_cache_env_vars`, edition-2024
  `unsafe remove_var` held under a process-wide load mutex). Committed
  gate/degradation/doctor tests spawn children with truly-empty vars and
  assert no cwd spray (`assert_no_stray`); unit test
  `empty_vars_count_as_missing` covers the resolver logic.

## Implementation

- `src/embed.rs`: `ModelCacheSource` (`fastembed_cache_dir` | `hf_home`
  | `default`), `resolve_model_cache()` — order `HF_HOME` (non-empty) >
  `FASTEMBED_CACHE_DIR` (non-empty) > per-user default; fails closed
  naming `FASTEMBED_CACHE_DIR` and refusing `./.fastembed_cache`.
  Default: `cfg!(windows)` → `%USERPROFILE%\.cache\fastembed`, else
  `$XDG_CACHE_HOME/fastembed` when set **and absolute**, else
  `$HOME/.cache/fastembed`. Empty counts as missing; relative XDG falls
  through to HOME. Pure helpers (`resolve_model_cache_with`,
  `default_model_cache_dir(home, xdg, is_windows)`) keep every branch
  unit-testable on every platform. `stray_model_caches()` (vault
  `.fastembed_cache` + cwd `.fastembed_cache`, skipping the effective
  dir and vault≡cwd duplicates).
- `BgeSmallEmbedder::load` (`src/embed.rs`): sanitizes, resolves,
  passes `with_cache_dir`, and wraps download failures with the resolved
  path — `init BGE-small-en-v1.5 via fastembed (model cache: <path>)`
  (condition 6). Serialized with `LOAD_LOCK`.
- `src/store.rs` `doctor`: new `model_cache {path, source, exists,
  size_bytes}` (informational; `unresolved` + `""` when home missing),
  plus warn-level `stray-model-cache` issues naming the folder and saying
  deletion is safe after confirming the shared cache. `validate` stays
  green (warns only); non-embedding commands never resolve-fail.
- Degradation (condition 3, pre-existing paths kept): hybrid CLI
  (`main.rs:645`), MCP per-call (`mcp.rs:569`), watch, and serve already
  fall back to FTS-only with `… FTS-only: {err:#}`; FTS never loads the
  model. Vector/`embed` fail closed with the cache-path error.

## Tests

- Unit (`src/embed.rs`, run in **both** builds): explicit-wins,
  HF_HOME-precedence, empty-as-missing, Windows-USERPROFILE-not-HOME,
  Windows-no-home-None, XDG-absolute-wins, XDG-relative-falls-back,
  HOME-only, all-missing-None, unresolvable-fails-naming-var-and-cwd,
  stray-skips-effective-and-duplicates. (`//tmp/xdg` is absolute under
  both unix and Windows path rules so the unix-XDG test runs on Windows.)
- `doctor_reports_model_cache_and_vault_stray` (`src/store.rs`): path +
  source + warn-with-“safe to delete”; `ok` stays true.
- Integration (`tests/model_cache.rs`, embed-gated): **gate test**
  (env unset, shared cache snapshotted before/after to prove read-only,
  `HF_ENDPOINT=https://127.0.0.1:1` so any fetch fails fast — init,
  embed, fts/vector/hybrid all find the note, no strays, cache
  byte-identical); **degradation test** (poisoned env: FTS ok, hybrid ok
  + `FTS-only` on stderr, vector/embed fail naming the cache, no
  strays); **doctor test** (prints path+source, vault stray warns,
  validate green, poisoned env → `source: unresolved`, `ok: true`).
  Model tests skip cleanly when the shared cache is cold (CI-safe).

## Verification results

- `cargo fmt --check`: clean. `cargo clippy --locked --all-targets --
  -D warnings`: clean; same with `--features embed`: clean.
- `cargo test --locked`: 83 lib + 14 safety-gaps + 1 version, all pass.
- `cargo test --locked --features embed`: 87 lib + 3 model_cache + 14 +
  1, all pass (one pre-existing `doctor_flags_missing_and_untracked`
  assert widened to also allow the environmental `stray-model-cache`
  warn — errors-only assert untouched).
- Smokes (fresh `target\debug` embed build): adoption 11/11, mcp all
  green, http all green (incl. read-only + token).
- `eval/run.ps1`: hybrid answerable **34/34** (6+7+5+4+4+8);
  `eval/results.json` reverted afterwards.
- Adversarial: 51/51 rows identical to `baseline.json` (**zero worse**,
  zero better); `eval/adversarial/results.json` reverted.
- Manual throwaway demo (env fully unset, cwd = TEMP proj): init, embed
  `1/1`, vector search returns the note via real vectors, no strays in
  proj or vault, `doctor: ok, model_cache default → shared cache`.
- Offline error now ends with `(model cache: C:\…\fastembed)` (seen in
  the gate harness during development with an unreachable endpoint).

## Docs (condition 5: every live size line now carries the measured value)

Measured: **~40 MB download, ≈64 MB on disk** (`model_optimized.onnx`
63.39 MB + `tokenizer.json` 0.68 MB + metadata). History docs
(`docs/history/*`, `eval/dogfood-log.md`) frozen, untouched.

- `README.md:34` — `~40 MB download / ~64 MB on disk`; `:54-56` —
  no setup needed, env var is an explicit override.
- `docs/DEVELOPMENT.md:9-12` — size + per-user default + CI override note.
- `docs/STATUS.md:137-145` — size + default; env var as override.
- `docs/USAGE.md:137-143` (existing entries keep the var, new setups
  don't need it), `:184-193` (re-download troubleshooting → check
  `doctor`'s `model_cache`, delete strays), `:200-203` (`~64 MB on disk`
  cold load; culprit = cache location).
- `docs/ci.md:87-89` — size (workspace cache + `actions/cache`
  unchanged). `docs/opencode.md:37-40` — new entries need no env var.
- Unrelated MB figures (DB/RAM/binary sizes) left alone.

## Conditions compliance

1. `cfg!(windows)` home choice + empty-as-missing + per-branch tests
   (incl. HOME-differing-from-USERPROFILE) — done.
2. Gate test as specified (read-only proven by snapshot equality;
   skips if cold) — done, passing.
3. Resolver failure only affects embedding paths; FTS/hybrid/MCP
   degrade keyword-only with warning + test — done, passing.
4. `doctor` prints effective path (`HF_HOME` if set, else resolved
   default), exists + size; strays warn; empty-`HF_HOME` tested,
   handled (strip), upstream behavior reported above — done.
5. MB lines fixed, list above — done.
6. Download/offline error includes resolved cache path — done.

## Install commands (NOT run — commit first, per instructions)

```powershell
git add src/embed.rs src/store.rs tests/model_cache.rs README.md docs/DEVELOPMENT.md docs/STATUS.md docs/USAGE.md docs/ci.md docs/opencode.md docs/history/handoff-model-cache-default.md
git commit -m "Stable per-user embedding model cache default"
Get-Process memor -ErrorAction SilentlyContinue | Stop-Process
& "C:\Users\Admin\.cargo\bin\cargo.exe" install --path . --features embed --locked
# restart watch: Task Scheduler → run `memor watch` task (or log off/on)
Get-Process memor
opencode mcp list
```

## State delta

- `src/embed.rs`: + resolver (`resolve_model_cache`,
  `ModelCacheSource`, per-platform default, empty-as-missing, fail-closed
  error), + `stray_model_caches`, + sanitizer + `LOAD_LOCK` in
  `BgeSmallEmbedder::load` (explicit `with_cache_dir`, cache-path error
  context), + 11 unit tests.
- `src/store.rs`: + `ModelCacheInfo` / `DoctorReport.model_cache` +
  `model_cache_dir_size` + stray-issue collection in `doctor()`; updated
  1 pre-existing test assert for the new warn; + 1 doctor cache test.
- `tests/model_cache.rs` (new): gate, degradation, doctor integration
  tests (embed-gated, skip-if-cold, read-only shared-cache proof).
- Docs: 9 size/wording touch-ups listed above; env var recast from
  required setting to optional override (live config untouched).
- No changes to retrieval, chunking, schema, MCP tools, entry-point
  wiring, or any vault/index format. Working tree still contains
  pre-existing unrelated modifications (Cargo.toml, main/mcp/service/
  vault/watch, opencode §1b, safety-gaps, etc.) — out of scope, not
  mine, not reviewed here.
