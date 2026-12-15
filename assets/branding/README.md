# Memor branding assets

Canonical brand assets for Memor. Moved here from `Documents/` on 2026-12-15;
these are the assets to use (owner-confirmed). Do not edit the SVGs in place —
replace with a new export and note the change in the vault.

| File | Asset | viewBox | Intended use |
|---|---|---|---|
| `memor-logo.svg` | Logo / icon mark only (light bg) | `0 0 146.74 180.21` | App icon, favicon source, collapsed rail, compact spots |
| `memor-logo-dark.svg` | Logo / icon mark only (dark bg) | `0 0 146.74 180.21` | Same, for dark backgrounds |
| `memor-brand-name.svg` | Wordmark ("memor") only (light bg) | `0 0 239.74 109.33` | Sidebar wordmark slot (replaces text-only `.app-name`) |
| `memor-brand-name-dark.svg` | Wordmark only (dark bg) | `0 0 239.74 109.33` | Same, for dark backgrounds |
| `memor-logo-name.svg` | Lockup: logo + wordmark (light bg) | `0 0 361.21 180.21` | Headers, docs, README, splash / about surfaces |
| `memor-logo-name-dark.svg` | Lockup (dark bg) | `0 0 361.21 180.21` | Same, for dark backgrounds (README `<picture>` source) |

Notes:

- Integrated into the UI 2026-12-15 (route-served, see
  `notes/2026-12-15-memor-branding-ui-integration-plan.md`): wordmark in the
  sidebar head, logo as favicon and collapsed-rail mark, served by
  `src/service.rs` from these files via `include_str!` at `/brand/*.svg`.
- Prior decision this supersedes: keep the wordmark text-only until a
  branding decision exists (`notes/2026-12-14-memor-vault-switcher-placement-correction.md`,
  branding scoped out separately in `notes/2026-12-10-memor-ui-layout-decisions-v2.md`).
- Session record: `notes/2026-12-15-memor-branding-assets-moved.md`.
- Dark variants (`*-dark.svg`) are derived copies of the canonical SVGs with
  the fill `#1e1e1e` -> `#f0f0f0` (2026-12-15, for dark-mode READMEs). Regenerate
  them the same way if the canonical exports ever change.
- Font licensing: the SVGs embed an unmodified subset of Excalifont
  (used by the wordmark text). Excalifont is Copyright (c) 2024 by
  Excalidraw and licensed under SIL OFL 1.1; notice and full license text
  are in `LICENSE-EXCALIFONT.txt`. Keep that file with any redistribution
  of the SVGs.
