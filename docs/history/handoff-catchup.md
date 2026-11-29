# Handoff: catch-up system (CATCHUP.md, handoff convention, build hash)

No commits, tags, or version bump. No vault operations on real data; all
vault work ran in `$env:TEMP` throwaways. Installed binary untouched.

## 1. Phase 1 findings

- `--version` comes from clap's `version` attribute (`main.rs:21`) reading
  `CARGO_PKG_VERSION`. No `build.rs` existed. MCP `serverInfo.version`
  is a separate literal (`mcp.rs:485`) — semantics frozen, out of scope.
- Consumers checked: smokes assert `serverInfo.name` only; eval scripts,
  tests, and CI never parse `--version`; `USAGE.md:29` shows the old bare
  output (updated to the hash pattern in Phase 2); history handoffs
  recording old outputs are frozen provenance, never touched.
- No `tests/` dir existed (assert_cmd+predicates were already dev-deps).

## 2. Design (as implemented)

- `build.rs` (std only, never fails the build): `git rev-parse --short
  HEAD` → hash, `git status --porcelain` non-empty (incl. untracked) →
  `-dirty`, any failure → `unknown`. `rerun-if-changed` covers `.git/HEAD`
  + the ref it names (detached HEAD and `gitdir:` worktrees handled
  best-effort) **plus** `src/`, `Cargo.toml`, `Cargo.lock`, `build.rs`.
- clap: `version = concat!(env!("CARGO_PKG_VERSION"), " (",
  env!("MEMOR_BUILD_HASH"), ")")` → `memor 0.1.0 (abc1234[-dirty]|unknown)`.
- `docs/CATCHUP.md` (~80 lines, product, updated in place); `docs/README.md`
  gains the product entry + the `## State delta` convention (Changed /
  Pending / Hazardous; finisher copies it into CATCHUP.md replacing stale
  lines); `docs/CATCHUP-PROMPT.md` + `.memorignore` entry with why-comment
  (prompt is meta-instruction, CATCHUP.md stays indexed).
- Probe constraint honored: the Decisions line contains drop / second /
  read-only / server, and returns top-1 for that exact question.

## 3. Verification (commands run, results)

- `fmt --check`, clippy default + embed (`-D warnings`) clean.
- `cargo test --locked` 67 pass; `--features embed` 71 pass (incl. new
  `tests/version.rs`, which accepts hash / hash-dirty / unknown).
- mcp-smoke, http-smoke, adoption-smoke green; `eval/run.ps1` hybrid 34/34
  (fixture untouched, `results.json` reverted); adversarial 51/51, zero
  worse rows.
- Dirty flag: tree with uncommitted changes prints
  `memor 0.1.0 (6502aff-dirty)` (shown twice, incl. after a no-clean
  incremental rebuild — rerun-if-changed fires). No-git (git hidden from
  PATH + touched build.rs): compiles, prints `memor 0.1.0 (unknown)`.
  **Honest gap:** a truly clean tree cannot be demonstrated without
  committing (porcelain counts untracked files, and these feature files
  are uncommitted), so the `(hash)`-without-suffix form is verified by
  code path + the scheduled post-catch-up reinstall, not by a live run.
- Link check on README/CATCHUP/README-docs: all resolve. `git grep -n -i
  -E "BANDAI|PATS|bnpi"`: only the already-reviewed filename
  meta-references in older handoffs — no new hits.
- Docs throwaway (fresh copy **without** `.memor/`, init+embed+doctor):
  9 notes / 67 chunks / 67 vectors, doctor clean with no chunker
  warning, list = product set incl. CATCHUP.md (no PROMPT/STATUS/history/
  private), probe top-1 = CATCHUP.md Decisions, audit 9 creates + 0
  rebuild rows. (First attempt accidentally copied the real docs `.memor`
  into the throwaway — audit timestamps exposed it; redone clean. Noted
  so nobody "verifies" a copy that drags a live DB along.)

## 4. Exact commands for me (print-only, NOT run)

After the catch-up task lands (it will commit first):

```powershell
Get-Process -Name "memor" -ErrorAction SilentlyContinue | Stop-Process
cargo install --path . --features embed --locked
& "$env:USERPROFILE\.cargo\bin\memor.exe" --version   # expect memor 0.1.0 (<hash>)
& "$env:USERPROFILE\.cargo\bin\memor.exe" --vault "C:\Users\Admin\Documents\Notes" watch --embed
```

No rebuild: nothing about chunking changed. No vault commands needed to
validate the install beyond `--version`.

## 5. Noticed but not touched

- Single-server `memor-ro` mentions may still linger in older docs; the
  opencode wiring doc is current (single server + deny list).
- `tests/version.rs` only ever observes the local tree state (dirty here,
  unknown in tarballs); the clean-tree form gets its first live sighting
  at the scheduled reinstall.

## State delta

- Changed: CATCHUP.md + convention + prompt (uncommitted); build hash in
  `--version` with dirty/unknown handling (uncommitted); USAGE version
  example; `tests/version.rs`.
- Pending (not yet applied / installed / run on real data): commit this
  batch; the scheduled reinstall (no rebuild); dogfood logging.
- Hazardous: none introduced. Standing ones: pre-hash binaries can't
  prove freshness (this task retires that); trash unversioned; no
  off-machine copy; docs vault has no watcher; unanswerables don't
  abstain; mirror crowding is repo hygiene.
