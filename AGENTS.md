# AGENTS.md

## Memor is mandatory, not opt-in

This project's decisions, retros, and plans live in the configured Memor vault
(MCP server `memor_*`), not only in git or in this file. Use it on every
substantive task, without being asked:

1. **Start** — call `memor_get_context` with the task topic (or `memor_search`
   + `memor_get_backlinks` fan-out). State the prior decisions you found
   *before* proposing options or writing code.
2. **Before designing** — search the vault for an existing decision on the same
   subject. A recorded constraint wins over fresh analysis; if you disagree
   with it, say so explicitly and cite both notes.
3. **During** — at every phase boundary, checkpoint a dated note
   (`memor_checkpoint`, or `memor_create_note` / `memor_update_note`):
   date + reason header, `[[wikilinks]]` to companions, Initial
   recommendations last.
4. **Checkpoint** — a checkpoint is **git commit + memor sync + verified
   status**: run `memor_checkpoint` (CLI `memor checkpoint`), which runs
   scan + intake + status and fails if embeddings are pending or semantic
   data is stale. Do not claim a slice is done while that check fails. Pass
   `path`/`commit`/`branch`/`verification`/`follow_ups` to write the
   checkpoint note in the same step (`memor_checkpoint` stays available in
   `--read-only` as the sanctioned structured checkpoint note path; direct
   note mutators stay hidden). Intake is bounded and single-flight: if
   `memor_intake_vault`/`memor_checkpoint` returns `completed:false`, call
   it again until true; if it returns `already_running:true`, wait and check
   `memor_status` instead of retrying concurrently.
5. **End** — finalize the session note, verify with `memor_search` +
   `memor_get_backlinks`, and report the note path unprompted.

Do not wait for the user to say "memorize". If a decision was made, it is
expected to be in the vault by the time you answer.

Standing rules of record: `notes/2026-12-03-memor-standing-rules.md`
(session ritual is rule 5).

## Repo-specific gates

- Never judge UI screenshots from a running `serve` without confirming the
  installed binary is newer than the code under test; restart `serve` and
  hard-refresh first.
- `cargo test` and `eval/ui-browser-smoke.ps1` must be green before claiming a
  UI change is done.
- Token-lean MCP defaults (2026-12-30 audit): search/get_context hits are
  compact; pass `provenance=true` only for writes/audit; prefer `read_section`
  over full `read_note`; `list_notes`/`audit_log` default limit 20;
  `get_context` expands only stale notes (multi-note matches are not
  conflicts) and pins standing rules only with `include_rules=true` (once per
  session). For deltas use `since`/`after_id` on `audit_log`/`list_notes`; save
  the newest audit id in the session note as the next cursor.
