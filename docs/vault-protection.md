# Vault protection (git history)

Your vault is plain Markdown; the index (`.memor/memor.db`) is rebuildable.
Git gives the Markdown a history (bad edits and accidental deletes are
recoverable). Run the commands below with the vault as working directory
(e.g. `cd Documents\Notes`). Nothing here touches the index or any server.

## 1. One-time setup

```powershell
cd Documents\Notes
git init
git branch -M main
```

Create `.gitignore` in the vault root with exactly:

```gitignore
.memor/
```

Verify: `git status --short` must never show `.memor/` (the SQLite DB,
FTS index, vectors, and trash live under `.memor/`).

Trash location (verified in `src/store.rs`): deleted notes are parked at
`.memor/trash/<note-id>.md` **inside the vault**. That means trash is
covered by the `.memor/` ignore rule and is *not* versioned — restore
works from the running server (`restore_note`), not from git history.
If you want deleted content in git, commit *before* deleting.

## 2. First commit

```powershell
git add -A
git status --short   # confirm: only .md files + .gitignore, no .memor/
git commit -m "vault: initial import"
```

## 3. Commit routine (daily, or after any writing session)

```powershell
git add -A
git status --short   # quick sanity: what changed is what you wrote
git commit -m "vault: <one line, e.g. trip notes + inbox triage>"
```

Tips:

- Commit messages are for future-you: what kind of notes, not internals.
- `memor audit` shows the operation history (creates/updates/moves/
  deletes/conflicts); git shows the content diffs. They complement each other.
- If `memor doctor` ever reports `trash-missing`, `fts-drift`, or
  `stale-chunker`, commit first, then `memor rebuild`. Rebuild preserves
  note IDs, revisions, tombstones, audit history, and trash, and snapshots
  the DB to `.memor/backups/` (last 3 kept) before changing anything.

Snapshots live inside `.memor/` — they are not versioned and not
off-machine. They protect against a bad rebuild, not disk loss: for a real
backup, copy `.memor/memor.db` somewhere stable (plus git, which already
covers the Markdown).

## What this does not do

- No second machine or cloud copy — deliberately out of scope.
- No encryption at rest (rely on disk + host privacy).
- No multi-device merge workflow beyond what git gives you.
- No automation (`watch` does not commit; commit explicitly).
