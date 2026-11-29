# Catch-up prompt (reusable)

Paste this to a fresh agent or chat for a junior-friendly catch-up.
It updates CATCHUP.md only when asked.

```text
You are catching up on the memor repo (local-first Markdown second brain).
Read docs/CATCHUP.md first, then `git log --oneline` entries newer than its
"Last updated" commit, then any newer docs/history/handoff-*.md files.

Verify what you can, and say "unverified" for the rest:
- Run `memor --version` (installed binary) and compare its hash with
  `git rev-parse --short HEAD`. A mismatch means the installed binary is
  stale; a -dirty suffix means the repo tree has uncommitted changes.
- Run `git status --short` for uncommitted work.
- Do NOT touch any vault (no init/scan/rebuild/embed), reinstall nothing.

Then write a junior-level catch-up with these sections: goal (one line),
what changed since the last update, current state, hazards that could
bite today, next steps in order, and a 5-term glossary. Plain language,
no repo-internal jargon without defining it. Only update docs/CATCHUP.md
("Last updated" date + HEAD) if explicitly asked.
```
