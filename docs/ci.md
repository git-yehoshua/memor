# CI

## Jobs

| Job | Trigger | OS | Blocking |
|---|---|---|---|
| `fmt` (`cargo fmt --check`) | every push | ubuntu | yes |
| `clippy` (`-D warnings`) | every push | Win / Linux / macOS | Windows only |
| `test` (default features) | every push | Win / Linux / macOS | Windows only |
| `build` (default features) | every push | Win / Linux / macOS | Windows only |
| `audit` (`cargo audit`) | every push | ubuntu | no (known findings, see below) |
| `dist-plan` (`dist plan`) | every push | ubuntu | yes |
| `build-embed` (`--features embed`) | PR / `main` / nightly / manual | Win / Linux / macOS | Windows only |
| `smoke` (`mcp-smoke`, `http-smoke`) | PR / `main` / nightly / manual | Win / Linux / macOS | Windows only |
| `eval-gate` (`run.ps1`, hybrid 34/34) | PR / `main` / nightly / manual | Win / Linux | Windows only |

Windows is required to merge. Linux and macOS run with `continue-on-error`,
so their failures show as advisory (neutral) until promoted. Required-ness
itself is configured in branch protection, not in YAML.

## How to run each job locally

```powershell
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --locked
cargo build --locked --features embed
cargo install cargo-audit --locked --version 0.22.0; cargo audit
cargo install cargo-dist --locked --version 0.28.0; dist plan
./eval/mcp-smoke.ps1
./eval/http-smoke.ps1
./eval/run.ps1 -Vault eval/vault
```

The eval gate additionally needs an embedded fixture vault first:

```powershell
cargo run --locked --features embed -p memor --bin brain -- --vault eval/vault scan
cargo run --locked --features embed -p memor --bin brain -- --vault eval/vault embed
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
- `eval-gate`: prints `hybrid eval gate: N/34`. Open `eval/results.json` and
  filter `mode == "hybrid"` rows with `expected_in_top5 == false` for the misses.
- `audit`: `cargo audit` names the advisory and affected crate; fix by `cargo update -p <crate>`.
  Known findings (2026-11-28, advisory, not blocking): `libsqlite3-sys 0.35.0`
  via `rusqlite 0.37.0` (RUSTSEC-2026-0459, fix needs a rusqlite upgrade) and
  `time 0.3.45` via `fastembed` (RUSTSEC-2026-0009, fix needs upstream
  `fastembed`/`ort` releases); plus unmaintained warnings for `chrono` and
  `paste`. First run downloads the advisory DB (slow); later runs use the cache.
- `dist-plan`: manifest/config error — the message names the missing field.

## Model cache

`FASTEMBED_CACHE_DIR` points at `<workspace>/.fastembed_cache` and is cached per OS
(`actions/cache`, key includes `runner.os`). The ~40 MB model downloads once per
OS/Cargo.lock, then smokes and the eval gate run offline.

## Determinism and privacy

Smoke scripts resolve the repo from their own location (any working directory),
pick `brain` vs `brain.exe` automatically, and bind ephemeral free ports
(`$env:MEMOR_SMOKE_PORT` overrides with a fixed base for debugging).
CI uses only the committed fixture vault — no real notes, no secrets,
no network beyond the model download and dependency fetch.

## Release dormancy

`.github/workflows/release.yml` triggers only on `v*` tags and currently only
plans — it cannot publish. CI (`dist-plan`) runs `dist plan` on every push.
No workflow creates tags, bumps versions, or uploads artifacts.

## Promoting Linux/macOS to required

1. Get four consecutive green weeks on `main` and nightly runs for that OS.
2. Confirm at least one human run of smokes + eval gate on a real machine.
3. Remove the `continue-on-error` line for that OS (use a per-OS expression or
   split the matrix) and mark the check required in branch protection.
4. Note the promotion date in this file.
