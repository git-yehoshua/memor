//! Vault registry: the set of vaults one `serve` exposes to the UI.
//!
//! The registry is user config (not vault content). The HTTP surface may only
//! name vaults by registry id; paths never come from the browser.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// One vault exposed by `serve`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultEntry {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
}

/// On-disk registry shape.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Registry {
    #[serde(default)]
    pub primary: String,
    #[serde(default)]
    pub vaults: Vec<VaultEntry>,
}

/// Resolved set used by the server (registry + this session's `--vault`).
#[derive(Clone, Debug, Default)]
pub struct VaultSet {
    pub primary: String,
    pub entries: Vec<VaultEntry>,
}

impl VaultSet {
    pub fn from_registry(reg: &Registry) -> Self {
        let primary = if reg.vaults.iter().any(|v| v.id == reg.primary) {
            reg.primary.clone()
        } else {
            reg.vaults.first().map(|v| v.id.clone()).unwrap_or_default()
        };
        Self {
            primary,
            entries: reg.vaults.clone(),
        }
    }

    /// Add a session vault if it is not already present; returns its id.
    pub fn ensure(&mut self, path: &Path) -> String {
        let canon = canonical(path);
        if let Some(e) = self
            .entries
            .iter()
            .find(|e| canonical(&e.path) == canon)
        {
            return e.id.clone();
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("vault")
            .to_string();
        let taken: Vec<String> = self.entries.iter().map(|e| e.id.clone()).collect();
        let id = unique_id(&slug(&name), &taken);
        self.entries.push(VaultEntry {
            id: id.clone(),
            name,
            path: path.to_path_buf(),
        });
        if self.primary.is_empty() {
            self.primary = id.clone();
        }
        id
    }

    pub fn resolve(&self, id: Option<&str>) -> Option<&VaultEntry> {
        match id {
            Some(id) => self.entries.iter().find(|e| e.id == id),
            None => self.primary_entry(),
        }
    }

    pub fn primary_entry(&self) -> Option<&VaultEntry> {
        self.entries
            .iter()
            .find(|e| e.id == self.primary)
            .or_else(|| self.entries.first())
    }
}

/// Registry file location: explicit override, else the user config dir.
pub fn registry_path(override_path: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = override_path {
        return Ok(p.to_path_buf());
    }
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    };
    let base = base.context(
        "cannot resolve the vault registry location; pass --registry <file> \
         (or set MEMOR_VAULT_REGISTRY)",
    )?;
    Ok(base.join("memor").join("vaults.json"))
}

/// Load the registry; a missing file is an empty registry (not an error).
pub fn load(path: &Path) -> Result<Registry> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .with_context(|| format!("parse vault registry {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Registry::default()),
        Err(e) => Err(e).with_context(|| format!("read vault registry {}", path.display())),
    }
}

/// Write the registry atomically (temp file + rename).
pub fn save(path: &Path, reg: &Registry) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create {}", parent.display()))?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(reg)?)
        .with_context(|| format!("write {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("replace {}", path.display()))?;
    Ok(())
}

/// True when the path looks like an initialized vault.
pub fn available(path: &Path) -> bool {
    path.join(".memor").join("memor.db").is_file()
}

/// Add (or update the name of) a vault; returns its id.
pub fn add(reg: &mut Registry, path: &Path, name: Option<&str>) -> Result<String> {
    let canon = canonical(path);
    if let Some(e) = reg.vaults.iter_mut().find(|e| canonical(&e.path) == canon) {
        if let Some(n) = name {
            e.name = n.to_string();
        }
        if reg.primary.is_empty() {
            reg.primary = e.id.clone();
        }
        return Ok(e.id.clone());
    }
    let display = name
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("vault")
                .to_string()
        });
    let taken: Vec<String> = reg.vaults.iter().map(|e| e.id.clone()).collect();
    let id = unique_id(&slug(&display), &taken);
    reg.vaults.push(VaultEntry {
        id: id.clone(),
        name: display,
        path: path.to_path_buf(),
    });
    if reg.primary.is_empty() {
        reg.primary = id.clone();
    }
    Ok(id)
}

/// Remove a vault by id; returns true when something was removed.
pub fn remove(reg: &mut Registry, id: &str) -> bool {
    let before = reg.vaults.len();
    reg.vaults.retain(|e| e.id != id);
    if reg.primary == id {
        reg.primary = reg.vaults.first().map(|e| e.id.clone()).unwrap_or_default();
    }
    reg.vaults.len() != before
}

/// Filesystem-normalized path for comparisons (falls back to the raw path).
fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// URL/id-safe slug: lowercase alphanumerics, single dashes.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "vault".to_string()
    } else {
        trimmed
    }
}

/// `base`, then `base-2`, `base-3`, … until unused.
pub fn unique_id(base: &str, taken: &[String]) -> String {
    if !taken.iter().any(|t| t == base) {
        return base.to_string();
    }
    for n in 2.. {
        let cand = format!("{base}-{n}");
        if !taken.iter().any(|t| *t == cand) {
            return cand;
        }
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_is_url_safe_and_dedupes() {
        assert_eq!(slug("My Notes!"), "my-notes");
        assert_eq!(slug("Bandai PATS"), "bandai-pats");
        assert_eq!(slug("---"), "vault");
        let taken = vec!["notes".to_string(), "notes-2".to_string()];
        assert_eq!(unique_id("notes", &taken), "notes-3");
        assert_eq!(unique_id("other", &taken), "other");
    }

    #[test]
    fn add_dedupes_by_canonical_path_and_updates_name() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("Notes");
        let b = dir.path().join("Bandai");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let mut reg = Registry::default();
        let id_a = add(&mut reg, &a, None).unwrap();
        assert_eq!(id_a, "notes");
        assert_eq!(reg.primary, "notes");
        // Same path with a different spelling -> same entry.
        let again = add(&mut reg, &a.join("."), Some("General")).unwrap();
        assert_eq!(again, id_a);
        assert_eq!(reg.vaults.len(), 1);
        assert_eq!(reg.vaults[0].name, "General");
        let id_b = add(&mut reg, &b, Some("Bandai PATS")).unwrap();
        assert_eq!(id_b, "bandai-pats");
        assert_ne!(reg.primary, id_b, "primary stays first");
        assert!(remove(&mut reg, &id_b));
        assert_eq!(reg.vaults.len(), 1);
        assert!(remove(&mut reg, &id_a));
        assert_eq!(reg.primary, "", "primary cleared with the last vault");
    }

    #[test]
    fn round_trip_and_missing_file_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memor").join("vaults.json");
        assert!(load(&path).unwrap().vaults.is_empty());
        let mut reg = Registry::default();
        add(&mut reg, dir.path(), Some("Tmp")).unwrap();
        save(&path, &reg).unwrap();
        let back = load(&path).unwrap();
        assert_eq!(back.vaults.len(), 1);
        assert_eq!(back.primary, back.vaults[0].id);
    }

    #[test]
    fn resolve_prefers_primary_and_rejects_unknown() {
        let set = VaultSet {
            primary: "b".into(),
            entries: vec![
                VaultEntry {
                    id: "a".into(),
                    name: "A".into(),
                    path: PathBuf::from("/a"),
                },
                VaultEntry {
                    id: "b".into(),
                    name: "B".into(),
                    path: PathBuf::from("/b"),
                },
            ],
        };
        assert_eq!(set.resolve(None).unwrap().id, "b");
        assert_eq!(set.resolve(Some("a")).unwrap().id, "a");
        assert!(set.resolve(Some("nope")).is_none());
    }

    #[test]
    fn available_requires_the_store_file() {
        let dir = tempfile::tempdir().unwrap();
        let v = dir.path().join("v");
        assert!(!available(&v));
        std::fs::create_dir_all(v.join(".memor")).unwrap();
        std::fs::write(v.join(".memor").join("memor.db"), b"").unwrap();
        assert!(available(&v));
    }
}
