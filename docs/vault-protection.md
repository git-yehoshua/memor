# Vault protection (git + off-machine copy)

Your vault is plain Markdown; the index (`.memor/memor.db`) is rebuildable.
Protect the Markdown, ignore the derived data, keep a second copy somewhere
else. Run the commands below with the vault as working directory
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
- `brain audit` shows the operation history (creates/updates/moves/
  deletes/conflicts); git shows the content diffs. They complement each other.
- If `brain doctor` ever reports `trash-missing` or `fts-drift`,
  commit first, then `brain rebuild`.

## 4. Off-machine copy (pick one)

- **Option A — private remote (recommended):** create an empty *private*
  repo on your git host, then:

  ```powershell
  git remote add origin <private-repo-url>
  git push -u origin main
  ```

  Afterwards: `git push` after writing sessions. Your notes are plain
  text — never push to a public repo.

- **Option B — existing cloud sync:** keep the vault folder inside
  OneDrive/Dropbox/etc. Git still gives you history; the sync folder
  gives you the off-machine copy. No extra step beyond the commit routine.

## 5. Restore check (do once, then yearly)

```powershell
git clone <your-remote-or-copy> C:\Temp\vault-restore-check
cd C:\Temp\vault-restore-check
# confirm your key notes open and read normally, then delete the check copy
```

You do **not** need to back up `.memor/` — `brain rebuild` regenerates it
from the Markdown.

## What this does not do

- No encryption at rest (rely on disk + host + remote-repo privacy).
- No multi-device merge workflow beyond what git gives you.
- No automation (`watch` does not commit; commit explicitly).
