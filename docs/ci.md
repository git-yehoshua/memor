# CI

Overlapping pushes to the same ref cancel earlier runs (`concurrency` with
`cancel-in-progress`). Every cargo job uses `Swatinem/rust-cache@v2`;
`cargo-audit`/`cargo-dist` install from prebuilt binaries via
`taiki-e/install-action` (no `cargo install` from source).

## Jobs

| Job | Trigger | OS | Blocking |
|---|---|---|---|
| `fmt` (`cargo fmt --check`) | every push | ubuntu | yes |
| `clippy` (`-D warnings`) | every push | Win | yes |
| `test` (default features) | every push | Win | yes |
| `build` (default features) | every push | Win | yes |
| `audit` (`cargo audit`) | every push | ubuntu | no (known findings, see below) |
| `dist-plan` (`dist plan`) | PR / `main` / nightly / manual | ubuntu | yes |
| `build-embed` (`--features embed`) | PR / `main` / nightly / manual | Win | yes |
| `smoke` (`mcp-smoke`, `http-smoke`) | PR / `main` / nightly / manual | Win | yes |
| `eval-gate` (`run.ps1`, hybrid 34/34) | nightly / manual | Win | no (advisory until 34/34 stable) |

All cargo test/build jobs run on Windows only. `fmt`/`audit`/`dist-plan`
stay on `ubuntu-latest` as OS-agnostic utility jobs (format check, advisory
scan, manifest check) — their results do not vary by OS. Required-ness
itself is configured in branch protection, not in YAML.

## How to run each job locally

```powershell
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --locked
cargo build --locked --features embed
cargo run --locked -p memor --bin memor -- --vault eval/vault scan
./eval/mcp-smoke.ps1
./eval/http-smoke.ps1
./eval/run.ps1 -Vault eval/vault
```

CI installs `cargo-audit`/`cargo-dist` from prebuilt binaries
(`taiki-e/install-action`); the `cargo install ...` lines below are the
local equivalent.

```powershell
cargo install cargo-audit --locked --version 0.22.0; cargo audit
cargo install cargo-dist --locked --version 0.28.0; dist plan
```

The eval gate additionally needs an embedded fixture vault first:

```powershell
cargo run --locked --features embed -p memor --bin memor -- --vault eval/vault scan
cargo run --locked --features embed -p memor --bin memor -- --vault eval/vault embed
```

`dist plan` (cargo-dist 0.28 installs a `dist` binary) must succeed without creating tags or artifacts.

## How to read a failure

- `fmt`: run `cargo fmt` and commit the result.
- `clippy`: fix the lint; `-D warnings` makes any warning fatal.
- `test`: failing test name points at the module; run it alone with
  `cargo test <name> -- --nocapture`.
- `build-embed`: usually the model download or `sqlite-vec` link — check the
  `FASTEMBED_CACHE_DIR` cache step ran and the error is not a network flake.
- `smoke`: the scripts print `PASS`/`FAIL` per assert; the failing assert names
  the broken behavior (e.g. `evil Origin rejected`). Re-run the single script.
  The smoke job builds, then scans the fixture vault (`--vault eval/vault scan`;
  the index is gitignored so fresh runners must scan), then runs `mcp-smoke`
  and `http-smoke` as separate steps so the failing script is obvious.
  A `FAIL search returns garden.md` with no index almost always means the scan
  step was skipped.
- `eval-gate`: nightly/manual-only and advisory (`continue-on-error`) until
  hybrid 34/34 is stable for weeks. Prints `hybrid eval gate: N/34`. Open `eval/results.json` and
  filter `mode == "hybrid"` rows with `expected_in_top5 == false` for the misses.
- `audit`: `cargo audit` names the advisory and affected crate; fix by `cargo update -p <crate>`.
  Known findings (2026-11-28, advisory, not blocking): `libsqlite3-sys 0.35.0`
  via `rusqlite 0.37.0` (RUSTSEC-2026-0459, fix needs a rusqlite upgrade) and
  `time 0.3.45` via `fastembed` (RUSTSEC-2026-0009, fix needs upstream
  `fastembed`/`ort` releases); plus unmaintained warnings for `chrono` and
  `paste`. First run downloads the advisory DB (slow); later runs use the cache.
- `dist-plan`: manifest/config error — the message names the missing field.

## Model cache

`FASTEMBED_CACHE_DIR` points at `<workspace>/.fastembed_cache` and is cached
(`actions/cache`, key includes `runner.os`). The model downloads once per
Cargo.lock (~40 MB download / ~64 MB on disk), then smokes and the eval gate run offline.

## Determinism and privacy

Smoke scripts resolve the repo from their own location (any working directory),
pick `memor` vs `memor.exe` automatically, and bind ephemeral free ports
(`$env:MEMOR_SMOKE_PORT` overrides with a fixed base for debugging).
CI uses only the committed fixture vault — no real notes, no secrets,
no network beyond the model download and dependency fetch.

## Release dormancy

`.github/workflows/release.yml` triggers only on `v*` tags and currently only
plans — it cannot publish. CI (`dist-plan`) runs `dist plan` on PRs, `main`,
nightly, and manual dispatch. No workflow creates tags, bumps versions, or
uploads artifacts.

## Dropped Linux/macOS legs (2026-11-30)

Linux/macOS matrix legs were removed: the team has no non-Windows machines
to reproduce OS-specific failures on, so those legs were pure noise.
To re-add an OS later:

1. Restore the matrix (`os: [windows-latest, ubuntu-latest, macos-latest]`)
   with `continue-on-error` for the non-Windows legs.
2. Get four consecutive green weeks on `main` and nightly runs for that OS.
3. Confirm at least one human run of smokes + eval gate on a real machine.
4. Remove the `continue-on-error` line for that OS and mark the check
   required in branch protection. Note the promotion date in this file.
