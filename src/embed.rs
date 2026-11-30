//! Embedding provider abstraction.
//!
//! v1: `EmbeddingProvider -> fastembed + BGE-small-en-v1.5` behind the
//! `embed` feature. Without the feature, builds use a deterministic
//! hashing stub so FTS-only flows and CI stay offline.

use anyhow::Result;
use std::path::{Path, PathBuf};

pub trait EmbeddingProvider {
    fn model_id(&self) -> &str;
    fn dims(&self) -> usize;
    fn embed(&mut self, inputs: &[&str]) -> Result<Vec<Vec<f32>>>;
    fn embed_query(&mut self, query: &str) -> Result<Vec<f32>> {
        Ok(self.embed(&[query])?.remove(0))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct StubEmbedder;

impl EmbeddingProvider for StubEmbedder {
    fn model_id(&self) -> &str {
        "stub-hashing-384"
    }
    fn dims(&self) -> usize {
        384
    }
    fn embed(&mut self, inputs: &[&str]) -> Result<Vec<Vec<f32>>> {
        Ok(inputs.iter().map(|t| hash_embed(t)).collect())
    }
}

/// Where the effective embedding-model cache directory came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelCacheSource {
    /// Explicit `FASTEMBED_CACHE_DIR` override (fastembed's own knob).
    FastembedCacheDir,
    /// `HF_HOME`, which fastembed honors above its own knob, so memor
    /// reports it as effective too (doctor would otherwise lie).
    HfHome,
    /// Stable per-user default, so a missing env var can no longer push
    /// the cache into the process working directory.
    Default,
}

impl ModelCacheSource {
    /// Stable snake_case label for `doctor` JSON output.
    pub fn as_str(self) -> &'static str {
        match self {
            ModelCacheSource::FastembedCacheDir => "fastembed_cache_dir",
            ModelCacheSource::HfHome => "hf_home",
            ModelCacheSource::Default => "default",
        }
    }
}

/// Resolved embedding-model cache directory plus its source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedModelCache {
    pub path: PathBuf,
    pub source: ModelCacheSource,
}

/// Resolve the embedding-model cache directory.
///
/// Order: non-empty `HF_HOME` first (fastembed honors it above everything,
/// so reporting anything else would be a lie), then non-empty
/// `FASTEMBED_CACHE_DIR` as the explicit override, then the per-user
/// default — `%USERPROFILE%\.cache\fastembed` on Windows, and elsewhere
/// `$XDG_CACHE_HOME/fastembed` when that is set and absolute, otherwise
/// `$HOME/.cache/fastembed`. Empty values count as unset.
///
/// Fails with a message naming `FASTEMBED_CACHE_DIR` when no home can be
/// found. It never falls back to fastembed's cwd-relative
/// `./.fastembed_cache`, which caused a ~64 MB re-download per fresh
/// working directory.
pub fn resolve_model_cache() -> Result<ResolvedModelCache> {
    let get = |key: &str| std::env::var(key).ok().filter(|v| !v.trim().is_empty());
    resolve_model_cache_with(&get)
}

fn resolve_model_cache_with(get: &dyn Fn(&str) -> Option<String>) -> Result<ResolvedModelCache> {
    if let Some(dir) = get("HF_HOME") {
        return Ok(ResolvedModelCache {
            path: PathBuf::from(dir),
            source: ModelCacheSource::HfHome,
        });
    }
    if let Some(dir) = get("FASTEMBED_CACHE_DIR") {
        return Ok(ResolvedModelCache {
            path: PathBuf::from(dir),
            source: ModelCacheSource::FastembedCacheDir,
        });
    }
    let home = if cfg!(windows) {
        get("USERPROFILE")
    } else {
        get("HOME")
    };
    match default_model_cache_dir(home, get("XDG_CACHE_HOME"), cfg!(windows)) {
        Some(path) => Ok(ResolvedModelCache {
            path,
            source: ModelCacheSource::Default,
        }),
        None => anyhow::bail!(
            "cannot resolve embedding-model cache directory: no per-user home found ({}); \
             set FASTEMBED_CACHE_DIR (or HF_HOME) to a writable directory; \
             refusing the working-directory default ./.fastembed_cache",
            if cfg!(windows) {
                "USERPROFILE is unset or empty"
            } else {
                "HOME and XDG_CACHE_HOME are unset or empty"
            }
        ),
    }
}

/// Per-user default cache directory. `is_windows` (rather than a bare
/// `cfg!`) keeps every branch unit-testable on every platform: pass
/// `cfg!(windows)` in production. Empty inputs count as missing; callers
/// pass raw env values through.
fn default_model_cache_dir(
    home: Option<String>,
    xdg_cache_home: Option<String>,
    is_windows: bool,
) -> Option<PathBuf> {
    let home = home.filter(|h| !h.trim().is_empty());
    if is_windows {
        // Windows has no XDG convention; HOME (MSYS/Git) may differ from
        // USERPROFILE, so only USERPROFILE counts here.
        return home.map(|h| PathBuf::from(h).join(".cache").join("fastembed"));
    }
    if let Some(xdg) = xdg_cache_home.filter(|x| !x.trim().is_empty()) {
        let p = PathBuf::from(&xdg);
        if p.is_absolute() {
            return Some(p.join("fastembed"));
        }
        // Relative XDG_CACHE_HOME is a spec violation; ignore it and fall
        // through to HOME rather than resolving against the cwd.
    }
    home.map(|h| PathBuf::from(h).join(".cache").join("fastembed"))
}

/// Drop present-but-empty cache vars before fastembed reads them.
/// Upstream maps an empty `HF_HOME` to `PathBuf::from("")` — the working
/// directory by another name — so an empty value must never reach it.
/// (Our own resolver already treats empty as missing; this keeps the
/// library's direct `env::var("HF_HOME")` read consistent with that.)
///
/// Must only be called with the embedder load lock held: process-env
/// mutation is `unsafe` in edition 2024, and the lock rules out a
/// concurrent env read from another loader thread.
#[cfg(feature = "embed")]
fn sanitize_empty_cache_env_vars() {
    for key in ["FASTEMBED_CACHE_DIR", "HF_HOME"] {
        if std::env::var(key).is_ok_and(|v| v.trim().is_empty()) {
            // SAFETY: the caller holds the process-wide embedder load lock,
            // and memor performs no other process-env mutation at runtime
            // (CLI env parsing runs once at startup before threads spawn),
            // so no thread can observe the environment mid-mutation.
            unsafe {
                std::env::remove_var(key);
            }
        }
    }
}

/// Candidate stray embedding-model caches: `.fastembed_cache` directly under
/// the vault root and under the process working directory. Those are the two
/// places fastembed's old cwd-relative default could land. Paths that ARE
/// the effective cache dir (explicitly configured there on purpose) are
/// skipped, as are duplicates when vault root and cwd coincide.
pub fn stray_model_caches(vault_root: &Path, cwd: &Path, effective: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for base in [vault_root, cwd] {
        let cand = base.join(".fastembed_cache");
        if !cand.is_dir() {
            continue;
        }
        if same_path(&cand, effective) || out.iter().any(|p| same_path(p, &cand)) {
            continue;
        }
        out.push(cand);
    }
    out
}

fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}
fn hash_embed(text: &str) -> Vec<f32> {
    use sha2::{Digest, Sha256};
    let mut v = vec![0f32; 384];
    let mut counter = 0u32;
    let mut filled = 0;
    while filled < 384 {
        let mut h = Sha256::new();
        h.update(text.as_bytes());
        h.update(counter.to_le_bytes());
        let digest = h.finalize();
        for b in digest.iter() {
            if filled >= 384 {
                break;
            }
            v[filled] = (*b as f32 / 255.0) * 2.0 - 1.0;
            filled += 1;
        }
        counter += 1;
    }
    // L2 normalize.
    let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-9);
    for x in &mut v {
        *x /= norm;
    }
    v
}

#[cfg(feature = "embed")]
pub mod fastembed_provider {
    use super::EmbeddingProvider;
    use anyhow::{Context, Result};

    /// BAAI/bge-small-en-v1.5 (quantized): 384-dim local English embeddings.
    /// Model downloads from HuggingFace on first use and caches on disk.
    /// The cache defaults to a stable per-user directory (see
    /// [`super::resolve_model_cache`]); `FASTEMBED_CACHE_DIR` (or `HF_HOME`)
    /// remains an explicit override.
    pub struct BgeSmallEmbedder {
        inner: fastembed::TextEmbedding,
    }

    /// Serializes model loads process-wide: env sanitizing mutates the
    /// process environment (unsafe in edition 2024), and holding this
    /// across `try_new` also keeps concurrent loads from racing the same
    /// first-download lock files.
    static LOAD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    impl BgeSmallEmbedder {
        pub fn load() -> Result<Self> {
            let _guard = LOAD_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            // Clean first so fastembed's own direct env reads (notably
            // `HF_HOME`) can never see an empty value our resolver ignored.
            super::sanitize_empty_cache_env_vars();
            let resolved = super::resolve_model_cache()?;
            let inner = fastembed::TextEmbedding::try_new(
                fastembed::TextInitOptions::new(fastembed::EmbeddingModel::BGESmallENV15Q)
                    .with_cache_dir(resolved.path.clone())
                    .with_show_download_progress(true),
            )
            .with_context(|| {
                format!(
                    "init BGE-small-en-v1.5 via fastembed (model cache: {})",
                    resolved.path.display()
                )
            })?;
            Ok(Self { inner })
        }
    }

    impl EmbeddingProvider for BgeSmallEmbedder {
        fn model_id(&self) -> &str {
            "BAAI/bge-small-en-v1.5"
        }
        fn dims(&self) -> usize {
            384
        }
        fn embed(&mut self, inputs: &[&str]) -> Result<Vec<Vec<f32>>> {
            let owned: Vec<String> = inputs.iter().map(|s| s.to_string()).collect();
            Ok(self.inner.embed(owned, None)?)
        }
        fn embed_query(&mut self, query: &str) -> Result<Vec<f32>> {
            // BGE v1.5 convention: prefix short queries with an instruction.
            let prefixed =
                format!("Represent this sentence for searching relevant passages: {query}");
            Ok(self.inner.embed(vec![prefixed], None)?.remove(0))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Env getter backed by a map. Builds the map internally so no borrow
    /// escapes; empty values are filtered, mirroring the production
    /// getter which treats empty as missing.
    fn resolve_with(pairs: &[(&str, &str)]) -> Result<ResolvedModelCache> {
        let map: HashMap<&str, &str> = pairs.iter().copied().collect();
        let get = |key: &str| {
            map.get(key)
                .map(|v| v.to_string())
                .filter(|v| !v.trim().is_empty())
        };
        resolve_model_cache_with(&get)
    }

    #[test]
    fn explicit_fastembed_cache_dir_wins_over_default() {
        let r = resolve_with(&[
            ("FASTEMBED_CACHE_DIR", "D:\\models\\emb"),
            ("USERPROFILE", "C:\\Users\\Admin"),
        ])
        .expect("explicit var resolves");
        assert_eq!(r.path, PathBuf::from("D:\\models\\emb"));
        assert_eq!(r.source, ModelCacheSource::FastembedCacheDir);
    }

    #[test]
    fn hf_home_takes_precedence_matching_upstream() {
        // fastembed's pull_from_hf honors HF_HOME above FASTEMBED_CACHE_DIR;
        // the resolver reports the dir that will actually be used.
        let r = resolve_with(&[
            ("HF_HOME", "D:\\hf"),
            ("FASTEMBED_CACHE_DIR", "D:\\models\\emb"),
        ])
        .expect("hf home resolves");
        assert_eq!(r.path, PathBuf::from("D:\\hf"));
        assert_eq!(r.source, ModelCacheSource::HfHome);
    }

    #[test]
    fn empty_vars_count_as_missing() {
        // Empty HF_HOME must not shadow an explicit override, and empty
        // values everywhere must fall through to the default/failure —
        // never to an empty (cwd-relative) path.
        let r = resolve_with(&[("HF_HOME", ""), ("FASTEMBED_CACHE_DIR", "D:\\models\\emb")])
            .expect("empty HF_HOME ignored");
        assert_eq!(r.source, ModelCacheSource::FastembedCacheDir);

        let r = resolve_with(&[("HF_HOME", "   "), ("USERPROFILE", "C:\\U")])
            .expect("whitespace HF_HOME ignored");
        assert_eq!(r.source, ModelCacheSource::Default);
    }

    #[test]
    fn windows_uses_userprofile_not_home() {
        // HOME (MSYS/Git shells) may differ from USERPROFILE; only the
        // latter counts on Windows.
        let home = "C:\\msys\\home\\bob";
        let got = default_model_cache_dir(Some("C:\\Users\\Bob".to_string()), None, true);
        assert_eq!(
            got,
            Some(
                PathBuf::from("C:\\Users\\Bob")
                    .join(".cache")
                    .join("fastembed")
            )
        );
        assert_ne!(home, "C:\\Users\\Bob");
    }

    #[test]
    fn windows_missing_userprofile_has_no_default() {
        assert_eq!(default_model_cache_dir(None, None, true), None);
        assert_eq!(
            default_model_cache_dir(Some("  ".to_string()), None, true),
            None
        );
    }

    #[test]
    fn non_windows_absolute_xdg_wins() {
        // `//tmp/xdg` is absolute under both unix and Windows path rules
        // (UNC host+share), so this unix-branch test also runs on Windows.
        let got = default_model_cache_dir(
            Some("/home/bob".to_string()),
            Some("//tmp/xdg".to_string()),
            false,
        );
        assert_eq!(got, Some(PathBuf::from("//tmp/xdg").join("fastembed")));
    }

    #[test]
    fn non_windows_relative_xdg_falls_back_to_home() {
        // A relative XDG_CACHE_HOME is a spec violation; never resolve
        // against the cwd — fall back to HOME.
        let got = default_model_cache_dir(
            Some("/home/bob".to_string()),
            Some("rel/xdg".to_string()),
            false,
        );
        assert_eq!(
            got,
            Some(PathBuf::from("/home/bob").join(".cache").join("fastembed"))
        );
    }

    #[test]
    fn non_windows_home_only_and_missing() {
        let got = default_model_cache_dir(Some("/home/bob".to_string()), None, false);
        assert_eq!(
            got,
            Some(PathBuf::from("/home/bob").join(".cache").join("fastembed"))
        );
        assert_eq!(default_model_cache_dir(None, None, false), None);
        assert_eq!(
            default_model_cache_dir(Some(String::new()), Some(String::new()), false),
            None
        );
    }

    #[test]
    fn unresolvable_home_fails_never_cwd() {
        let err = resolve_with(&[]).expect_err("no home must fail");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("FASTEMBED_CACHE_DIR"),
            "failure must name the override, got: {msg}"
        );
        assert!(
            msg.contains(".fastembed_cache"),
            "failure must name the refused cwd default, got: {msg}"
        );
    }

    #[test]
    fn stray_detection_skips_effective_and_duplicates() {
        let base = std::env::temp_dir().join(format!("memor-stray-test-{}", std::process::id()));
        let vault = base.join("vault");
        let cwd = base.join("cwd");
        std::fs::create_dir_all(vault.join(".fastembed_cache")).expect("mkdir vault stray");
        std::fs::create_dir_all(cwd.join(".fastembed_cache")).expect("mkdir cwd stray");
        let effective = base.join("shared");

        let strays = stray_model_caches(&vault, &cwd, &effective);
        assert_eq!(strays.len(), 2, "both strays reported: {strays:?}");

        // The effective dir is never a stray, even if named the same.
        let strays = stray_model_caches(&vault, &vault, &vault.join(".fastembed_cache"));
        assert!(
            strays.is_empty(),
            "effective dir is not a stray: {strays:?}"
        );

        // Same dir as vault and cwd is reported once.
        let strays = stray_model_caches(&vault, &vault, &effective);
        assert_eq!(strays.len(), 1);

        std::fs::remove_dir_all(&base).expect("cleanup");
    }
}
