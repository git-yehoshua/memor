//! Vault file enumeration with shared exclude rules.
//!
//! One function — [`walk_vault`] — enumerates the vault for `scan`, `doctor`,
//! `status`, and (indirectly) `rebuild` (which delegates to `scan`), so the
//! exclude rules can never disagree between commands. `watch` uses the same
//! [`ExcludeSet`] matcher in `is_index_relevant` to decide whether an event
//! matters; the rescan itself goes through `scan`, i.e. through this walker.
//!
//! Exclude semantics (documented for `.memorignore` and `--exclude`):
//!
//! - One entry per line. Blank lines and lines starting with `#` are ignored.
//!   Surrounding whitespace is trimmed. The file may use LF or CRLF line
//!   endings and may start with a UTF-8 BOM (stripped).
//! - An entry with **no `/`** is a directory name matched against every path
//!   component at any depth (`node_modules` excludes `a/node_modules/b/c.md`).
//!   Matching is case-sensitive: write names exactly as they appear on disk.
//! - An entry **containing `/`** is a glob matched against the vault-relative
//!   forward-slash path (`docs/drafts/*`). A leading `/` is stripped
//!   (`/docs/drafts` == `docs/drafts`). In a glob, `*` matches any run of
//!   characters except `/`, `?` matches one character except `/`, and a whole
//!   `**` segment matches zero or more path segments (so `docs/**` matches
//!   `docs` itself and everything under it).
//! - A glob also excludes everything under a matched directory: if the glob
//!   matches an ancestor directory of a file, the file is excluded (so
//!   `docs/drafts` excludes the whole subtree even without a trailing `/*`).
//! - No negation (`!` has no special meaning). `--exclude` patterns are
//!   in-memory only; `.memorignore` is the persistent mechanism.
//! - Hidden folders other than the built-in defaults (`.git` excluded, but
//!   `.github`, `.claude`, `.cursor`, …) stay indexed by default; add their
//!   names to `.memorignore` to exclude them.

use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Directory names excluded at any depth, even with no `.memorignore` file.
pub const DEFAULT_EXCLUDE_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    "target",
    "vendor",
    "build",
    "dist",
    ".venv",
    "__pycache__",
    ".memor",
];

/// Vault-root file holding persistent user exclude patterns.
pub const MEMORIGNORE: &str = ".memorignore";

/// A compiled set of exclude rules: built-in defaults + `.memorignore` + CLI extras.
#[derive(Debug, Clone, Default)]
pub struct ExcludeSet {
    dirs: HashSet<String>,
    globs: Vec<String>,
}

impl ExcludeSet {
    /// Built-in defaults only (used by unit tests and as the base of `load`).
    pub fn default_only() -> Self {
        Self {
            dirs: DEFAULT_EXCLUDE_DIRS.iter().map(|s| s.to_string()).collect(),
            globs: Vec::new(),
        }
    }

    /// Load defaults + `<vault>/.memorignore` + in-memory `extra` patterns.
    ///
    /// A missing `.memorignore` is normal (no user rules). An unreadable one
    /// warns and is treated as empty — enumeration must never fail because of
    /// an unreadable ignore file.
    pub fn load(vault_root: &Path, extra: &[String]) -> Self {
        let mut set = Self::default_only();
        let path = vault_root.join(MEMORIGNORE);
        match std::fs::read(&path) {
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes);
                for line in parse_ignore_lines(&text) {
                    set.add_entry(line);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                tracing::warn!("ignoring unreadable {MEMORIGNORE}: {e:#}");
            }
        }
        for pat in extra {
            let pat = pat.trim().trim_matches(|c| c == '\r' || c == '\n');
            if !pat.is_empty() && !pat.starts_with('#') {
                set.add_entry(pat);
            }
        }
        set
    }

    fn add_entry(&mut self, mut entry: &str) {
        entry = entry.trim();
        if entry.is_empty() || entry.starts_with('#') {
            return;
        }
        // A leading `/` anchors at the vault root; strip it (globs are always
        // vault-relative).
        let entry = entry.strip_prefix('/').unwrap_or(entry);
        // A trailing `/` marks a directory; the name match covers it.
        let entry = entry.strip_suffix('/').unwrap_or(entry);
        if entry.is_empty() {
            return;
        }
        if entry.contains('/') {
            self.globs.push(entry.to_string());
        } else {
            self.dirs.insert(entry.to_string());
        }
    }

    /// True if a vault-relative forward-slash path is excluded.
    ///
    /// `rel` may name a file or a directory; both are tested so directory
    /// pruning and file filtering agree.
    pub fn matches_rel(&self, rel: &str) -> bool {
        if rel.is_empty() {
            return false;
        }
        // Directory-name rule: any component matches at any depth.
        if rel.split('/').any(|comp| self.dirs.contains(comp)) {
            return true;
        }
        // Glob rule: match the full path or any ancestor directory, so a glob
        // naming a directory excludes its whole subtree.
        if self.globs.iter().any(|g| glob_match(g, rel)) {
            return true;
        }
        let mut prefix = rel;
        while let Some((parent, _)) = prefix.rsplit_once('/') {
            if self.globs.iter().any(|g| glob_match(g, parent)) {
                return true;
            }
            prefix = parent;
        }
        false
    }
}

/// Split ignore-file text into entries: trims whitespace (incl. CRLF),
/// strips one leading UTF-8 BOM, drops blanks and `#` comments.
fn parse_ignore_lines(text: &str) -> Vec<&str> {
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    text.lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect()
}

/// Glob match of `pattern` against vault-relative `path`.
///
/// `*` = any run except `/`, `?` = one char except `/`, a whole `**` segment
/// = zero or more segments. Matching is case-sensitive.
fn glob_match(pattern: &str, path: &str) -> bool {
    let pat: Vec<&str> = pattern.split('/').collect();
    let segs: Vec<&str> = path.split('/').collect();
    match_segs(&pat, &segs)
}

fn match_segs(pat: &[&str], segs: &[&str]) -> bool {
    if pat.is_empty() {
        return segs.is_empty();
    }
    if pat[0] == "**" {
        // `**` matches zero or more segments.
        return (0..=segs.len()).any(|i| match_segs(&pat[1..], &segs[i..]));
    }
    if segs.is_empty() {
        return false;
    }
    if !match_seg(pat[0], segs[0]) {
        return false;
    }
    match_segs(&pat[1..], &segs[1..])
}

/// Single-segment match: `*` runs (not crossing `/` — impossible here since
/// segments never contain `/`), `?` single chars. Byte-wise on chars.
fn match_seg(pat: &str, text: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Counts of files skipped during enumeration, by reason.
/// Maximum pruned directory names retained for the skipped report.
pub const MAX_PRUNED_DIR_NAMES: usize = 10;

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct SkippedCounts {
    /// Directories pruned by exclude rules (contents not enumerated).
    pub excluded_dirs: usize,
    /// Names of pruned directories (vault-relative, first N; see
    /// [`MAX_PRUNED_DIR_NAMES`]).
    pub excluded_dir_names: Vec<String>,
    /// Files matching exclude rules that were individually visited.
    pub excluded_files: usize,
    /// Symlinks / reparse points skipped (never followed).
    pub symlinks: usize,
    /// Non-`.md` files skipped, by lowercase extension (`""` = none).
    pub non_markdown: HashMap<String, usize>,
}

impl SkippedCounts {
    /// Total skipped files/dirs across all reasons (for one-line reports).
    pub fn total(&self) -> usize {
        self.excluded_dirs
            + self.excluded_files
            + self.symlinks
            + self.non_markdown.values().sum::<usize>()
    }

    /// Top non-markdown extensions, most common first (for the skipped report).
    pub fn top_extensions(&self, n: usize) -> Vec<(String, usize)> {
        let mut v: Vec<(String, usize)> = self
            .non_markdown
            .iter()
            .map(|(k, v)| {
                let label = if k.is_empty() {
                    "(no ext)".to_string()
                } else {
                    format!(".{k}")
                };
                (label, *v)
            })
            .collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        v.truncate(n);
        v
    }
}

/// Result of [`walk_vault`]: indexable files plus skip accounting.
pub struct WalkReport {
    /// Absolute paths of indexable `.md` files.
    pub files: Vec<PathBuf>,
    pub skipped: SkippedCounts,
    /// Vault-relative skipped paths; only populated when `verbose` is true
    /// (capped at 1000 entries).
    pub skipped_paths: Vec<String>,
}

/// Maximum skipped paths retained for `--verbose` listings.
const MAX_SKIPPED_PATHS: usize = 1000;

/// Enumerate indexable Markdown files under `root` with shared exclude rules.
///
/// Returns indexable `.md` paths plus skip counts. **Fails closed**: any walk
/// error aborts with `Err` and callers must purge nothing — scan checks this
/// result before mutating any index state.
pub fn walk_vault(root: &Path, excludes: &ExcludeSet, verbose: bool) -> Result<WalkReport> {
    let mut skipped = SkippedCounts::default();
    let mut md_files = Vec::new();
    let mut skipped_paths: Vec<String> = Vec::new();
    let mut note_skip = |rel: &str| {
        if verbose && skipped_paths.len() < MAX_SKIPPED_PATHS {
            skipped_paths.push(rel.to_string());
        }
    };

    let pruned: std::sync::Arc<std::sync::Mutex<usize>> =
        std::sync::Arc::new(std::sync::Mutex::new(0));
    let pruned_names: std::sync::Arc<std::sync::Mutex<Vec<String>>> =
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let walker = walkdir::WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_entry({
            let excludes = excludes.clone();
            let root = root.to_path_buf();
            let pruned = pruned.clone();
            let pruned_names = pruned_names.clone();
            move |e| {
                if e.depth() == 0 {
                    return true;
                }
                let rel = match e.path().strip_prefix(&root) {
                    Ok(r) => r.to_string_lossy().replace('\\', "/"),
                    Err(_) => return true,
                };
                if e.file_type().is_dir() && excludes.matches_rel(&rel) {
                    *pruned.lock().unwrap() += 1;
                    let mut names = pruned_names.lock().unwrap();
                    if names.len() < MAX_PRUNED_DIR_NAMES {
                        names.push(rel);
                    }
                    return false;
                }
                true
            }
        });

    for entry in walker {
        let entry = entry.map_err(|e| anyhow::anyhow!("vault walk failed: {e:#}"))?;
        if entry.depth() == 0 {
            continue;
        }
        // Symlinks/junctions are never followed or indexed.
        let rel = rel_of(entry.path(), root);
        if entry.file_type().is_symlink() {
            skipped.symlinks += 1;
            note_skip(&rel);
            continue;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        if excludes.matches_rel(&rel) {
            skipped.excluded_files += 1;
            note_skip(&rel);
            continue;
        }
        let is_md = entry
            .path()
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("md"))
            .unwrap_or(false);
        if !is_md {
            let ext = entry
                .path()
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
                .unwrap_or_default();
            *skipped.non_markdown.entry(ext).or_insert(0) += 1;
            note_skip(&rel);
            continue;
        }
        md_files.push(entry.into_path());
    }
    skipped.excluded_dirs = *pruned.lock().unwrap();
    skipped.excluded_dir_names = pruned_names.lock().unwrap().clone();
    if verbose {
        for rel in &skipped.excluded_dir_names {
            if skipped_paths.len() < MAX_SKIPPED_PATHS {
                skipped_paths.push(format!("{rel}/"));
            }
        }
    }
    Ok(WalkReport {
        files: md_files,
        skipped,
        skipped_paths,
    })
}

/// Vault-relative forward-slash form of an absolute walk path.
fn rel_of(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dir_names_match_at_any_depth() {
        let set = ExcludeSet::default_only();
        assert!(set.matches_rel("node_modules/pkg/README.md"));
        assert!(set.matches_rel("a/b/target/c.md"));
        assert!(set.matches_rel(".memor/memor.db"));
        assert!(!set.matches_rel("docs/setup.md"));
        assert!(!set.matches_rel(".github/CONTRIBUTING.md"));
        // A file merely *named* like a dir does not match: components are
        // compared whole (`build.md` != `build`).
        assert!(!set.matches_rel("notes/build.md"));
    }

    #[test]
    fn globs_match_paths_and_subtrees() {
        let mut set = ExcludeSet::default_only();
        set.add_entry("docs/drafts/*");
        assert!(set.matches_rel("docs/drafts/wip.md"));
        assert!(!set.matches_rel("docs/setup.md"));

        let mut set2 = ExcludeSet::default_only();
        set2.add_entry("docs/drafts");
        // Directory-prefix rule: the whole subtree is excluded.
        assert!(set2.matches_rel("docs/drafts/wip.md"));
        assert!(set2.matches_rel("docs/drafts/sub/deep.md"));
        assert!(!set2.matches_rel("docs/setup.md"));

        let mut set3 = ExcludeSet::default_only();
        set3.add_entry("**/secret.md");
        assert!(set3.matches_rel("secret.md"));
        assert!(set3.matches_rel("a/b/secret.md"));
        assert!(!set3.matches_rel("a/b/other.md"));
    }

    #[test]
    fn ignore_file_parsing_tolerates_comments_crlf_and_bom() {
        let text = "\u{FEFF}# comment\r\n\r\ndocs/drafts\r\nnode_modules\r\n";
        let lines = parse_ignore_lines(text);
        assert_eq!(lines, vec!["docs/drafts", "node_modules"]);
    }

    #[test]
    fn no_negation() {
        let mut set = ExcludeSet::default_only();
        set.add_entry("!docs/setup.md");
        // `!` is literal: this matches nothing in particular (and must not
        // un-exclude anything).
        assert!(!set.matches_rel("docs/setup.md"));
        assert!(set.matches_rel("node_modules/x.md"));
    }

    #[test]
    fn walk_fails_closed_on_missing_root() {
        let root = std::env::temp_dir().join("memor-walk-test-missing-dir-xyz");
        let _ = std::fs::remove_dir_all(&root);
        let set = ExcludeSet::default_only();
        assert!(walk_vault(&root, &set, false).is_err());
    }

    #[test]
    fn walk_counts_skips_and_prunes_excluded_dirs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        std::fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(root.join("docs/a.md"), "# A\n").unwrap();
        std::fs::write(root.join("node_modules/pkg/r.md"), "# R\n").unwrap();
        std::fs::write(root.join("notes.txt"), "x").unwrap();
        std::fs::write(root.join("photo.png"), "x").unwrap();
        let set = ExcludeSet::default_only();
        let report = walk_vault(root, &set, true).expect("walk");
        assert_eq!(report.files.len(), 1);
        assert_eq!(report.skipped.excluded_dirs, 1);
        assert_eq!(
            report.skipped.excluded_dir_names,
            vec!["node_modules".to_string()]
        );
        assert_eq!(report.skipped.non_markdown.get("txt"), Some(&1));
        assert_eq!(report.skipped.non_markdown.get("png"), Some(&1));
        // Verbose mode records where each skip came from.
        assert!(report.skipped_paths.iter().any(|p| p == "notes.txt"));
    }
}
