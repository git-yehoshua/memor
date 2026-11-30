//! Vault-root path confinement.
//!
//! Security rule: the agent may operate inside the configured vault,
//! not anywhere on the computer.

use std::fmt;
use std::path::{Component, Path, PathBuf};

#[derive(Debug)]
pub struct Vault {
    root: PathBuf,
    /// Capability handle: all note file IO goes through this directory
    /// handle, so even a validation bug cannot escape the vault.
    /// (The internal SQLite DB under `.memor/` uses absolute paths; it is
    /// never addressable through vault-relative note paths.)
    dir: cap_std::fs::Dir,
}

#[derive(Debug)]
pub enum VaultError {
    OutsideVault(String),
    AbsoluteNotAllowed(String),
    InvalidName(String),
    /// The vault directory does not exist. Only `memor init` creates it.
    MissingRoot(String),
    /// The directory exists but holds no `.memor/memor.db` index.
    /// Only `memor init` bootstraps one.
    NotInitialized(String),
    Io(std::io::Error),
}

impl fmt::Display for VaultError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VaultError::OutsideVault(p) => write!(f, "path escapes vault root: {p}"),
            VaultError::AbsoluteNotAllowed(p) => write!(f, "absolute paths not allowed: {p}"),
            VaultError::InvalidName(p) => write!(f, "invalid vault-relative path: {p}"),
            VaultError::MissingRoot(p) => write!(
                f,
                "vault directory does not exist: {}; run `memor init --vault {p}` to create it",
                friendly_path(p)
            ),
            VaultError::NotInitialized(p) => write!(
                f,
                "vault is not initialized: {} (no .memor/memor.db); run `memor init --vault {p}` to initialize it",
                friendly_path(p)
            ),
            VaultError::Io(e) => write!(f, "io error: {e}"),
        }
    }
}

/// Display a path without the `\\?\` verbatim prefix that
/// `canonicalize` adds on Windows; the raw path names the vault.
fn friendly_path(p: &str) -> &str {
    p.strip_prefix(r"\\?\").unwrap_or(p)
}

impl std::error::Error for VaultError {}

/// Windows reserved device names (case-insensitive, without extension).
const WINDOWS_RESERVED: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

impl Vault {
    pub fn open(root: impl AsRef<Path>) -> Result<Self, VaultError> {
        let root = root.as_ref().to_path_buf();
        std::fs::create_dir_all(&root).map_err(VaultError::Io)?;
        Self::open_canonical(root)
    }

    /// Open an existing vault directory. Refuses a missing root instead of
    /// creating it: only `memor init` (CLI) creates vault directories, so a
    /// typo'd `--vault` can never silently fork an empty vault.
    pub fn open_existing(root: impl AsRef<Path>) -> Result<Self, VaultError> {
        let root = root.as_ref().to_path_buf();
        if !root.is_dir() {
            return Err(VaultError::MissingRoot(root.display().to_string()));
        }
        Self::open_canonical(root)
    }

    fn open_canonical(root: PathBuf) -> Result<Self, VaultError> {
        let root = root.canonicalize().map_err(VaultError::Io)?;
        let dir = cap_std::fs::Dir::open_ambient_dir(&root, cap_std::ambient_authority())
            .map_err(VaultError::Io)?;
        Ok(Self { root, dir })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// A clone of the capability handle for stores and background tasks.
    /// (`Dir` is `Send + Sync`; every clone refers to the same directory.)
    pub fn dir_handle(&self) -> Result<cap_std::fs::Dir, VaultError> {
        self.dir.try_clone().map_err(VaultError::Io)
    }

    /// Validate a user-supplied vault-relative path and join it to the root.
    ///
    /// Rejects: absolute paths, `..` traversal, drive prefixes, UNC,
    /// symlinks escaping the vault, Windows reserved names, NUL/control chars.
    pub fn resolve(&self, rel: &str) -> Result<PathBuf, VaultError> {
        let rel = rel.replace('\\', "/");
        if rel.is_empty() {
            return Err(VaultError::InvalidName(rel));
        }
        let p = Path::new(&rel);

        if p.is_absolute() {
            return Err(VaultError::AbsoluteNotAllowed(rel));
        }
        // Reject drive-letter (`C:`) and UNC (`//server`) style inputs early.
        if rel.len() >= 2 && rel.as_bytes()[1] == b':' {
            return Err(VaultError::AbsoluteNotAllowed(rel));
        }
        if rel.starts_with("//") || rel.starts_with("\\\\") {
            return Err(VaultError::AbsoluteNotAllowed(rel));
        }
        if rel.contains('\0') || rel.chars().any(|c| c.is_control()) {
            return Err(VaultError::InvalidName(rel));
        }

        for comp in p.components() {
            match comp {
                Component::Prefix(_) | Component::RootDir => {
                    return Err(VaultError::AbsoluteNotAllowed(rel));
                }
                Component::ParentDir => {
                    return Err(VaultError::OutsideVault(rel));
                }
                Component::CurDir => {
                    return Err(VaultError::InvalidName(rel));
                }
                Component::Normal(os) => {
                    let s = os.to_string_lossy();
                    // No trailing dots/spaces (Windows), no reserved names.
                    if s.ends_with('.') || s.ends_with(' ') {
                        return Err(VaultError::InvalidName(rel));
                    }
                    let stem = s.split('.').next().unwrap_or("").to_ascii_lowercase();
                    if WINDOWS_RESERVED.contains(&stem.as_str()) {
                        return Err(VaultError::InvalidName(rel));
                    }
                    // Only .md files may be addressed as notes (dirs excluded here).
                    if s.contains(':')
                        || s.contains('*')
                        || s.contains('?')
                        || s.contains('"')
                        || s.contains('<')
                        || s.contains('>')
                        || s.contains('|')
                    {
                        return Err(VaultError::InvalidName(rel));
                    }
                }
            }
        }

        // Must end in .md (case-insensitive).
        if !rel.to_ascii_lowercase().ends_with(".md") {
            return Err(VaultError::InvalidName(format!(
                "{rel}: only .md notes are addressable in v1"
            )));
        }

        let joined = self.root.join(p);
        // Resolve symlinks where the target exists; otherwise lexically contain.
        let canonical_parent = joined
            .parent()
            .map(|par| {
                if par.exists() {
                    par.canonicalize().map_err(VaultError::Io)
                } else {
                    Ok(self.root.clone())
                }
            })
            .transpose()?
            .unwrap_or_else(|| self.root.clone());

        if !canonical_parent.starts_with(&self.root) {
            return Err(VaultError::OutsideVault(rel));
        }

        // Never address symlinks, junctions, or other reparse points, even
        // when they resolve inside the vault: the index only tracks regular
        // files, and following links would break that invariant.
        if let Ok(md) = std::fs::symlink_metadata(&joined) {
            if md.file_type().is_symlink() {
                return Err(VaultError::InvalidName(format!(
                    "{rel}: symlinks are not addressable"
                )));
            }
        }
        Ok(joined)
    }

    /// Path of the internal application database (search index derived and
    /// rebuildable; note IDs, revisions, tombstones, and audit history are
    /// preserved across rebuilds).
    pub fn db_path(&self) -> PathBuf {
        self.root.join(".memor").join("memor.db")
    }

    /// True when this vault holds an initialized index database.
    pub fn is_initialized(&self) -> bool {
        self.db_path().is_file()
    }

    /// Refuse a vault directory without an index: only `memor init`
    /// bootstraps `.memor/memor.db`, so every other entry point fails
    /// closed (naming the path) instead of running against an empty fork.
    pub fn require_initialized(&self) -> Result<(), VaultError> {
        if self.is_initialized() {
            return Ok(());
        }
        Err(VaultError::NotInitialized(self.root.display().to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_vault() -> Vault {
        let dir = std::env::temp_dir().join(format!("memor-vault-test-{}", std::process::id()));
        Vault::open(&dir).expect("open vault")
    }

    #[test]
    fn rejects_traversal() {
        let v = test_vault();
        assert!(v.resolve("../evil.md").is_err());
        assert!(v.resolve("sub/../../evil.md").is_err());
    }

    #[test]
    fn rejects_absolute_and_drive() {
        let v = test_vault();
        assert!(v.resolve("/etc/passwd.md").is_err());
        assert!(v.resolve("C:/evil.md").is_err());
        assert!(v.resolve("//server/share.md").is_err());
    }

    #[test]
    fn rejects_non_markdown_and_reserved() {
        let v = test_vault();
        assert!(v.resolve("note.txt").is_err());
        assert!(v.resolve("CON.md").is_err());
        assert!(v.resolve("aux.md").is_err());
    }

    #[test]
    fn accepts_normal_relative() {
        let v = test_vault();
        assert!(v.resolve("notes/hello.md").is_ok());
    }

    #[test]
    fn rejects_symlink_final_component() {
        let dir = tempfile::tempdir().expect("tempdir");
        let v = Vault::open(dir.path().join("vault")).expect("open vault");
        let outside = dir.path().join("outside.md");
        std::fs::write(&outside, "x").unwrap();
        let link = v.root().join("link.md");
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(&outside, &link).is_ok();
        #[cfg(not(windows))]
        let made = std::os::unix::fs::symlink(&outside, &link).is_ok();
        if !made {
            eprintln!("SKIP: cannot create symlinks (need privilege/developer mode)");
            return;
        }
        let err = v.resolve("link.md").unwrap_err().to_string();
        assert!(err.contains("symlink"), "{err}");
    }
}
