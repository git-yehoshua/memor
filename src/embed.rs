//! Embedding provider abstraction.
//!
//! v1: `EmbeddingProvider -> fastembed + BGE-small-en-v1.5` behind the
//! `embed` feature. Without the feature, builds use a deterministic
//! hashing stub so FTS-only flows and CI stay offline.

use anyhow::Result;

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
    pub struct BgeSmallEmbedder {
        inner: fastembed::TextEmbedding,
    }

    impl BgeSmallEmbedder {
        pub fn load() -> Result<Self> {
            let inner = fastembed::TextEmbedding::try_new(
                fastembed::TextInitOptions::new(fastembed::EmbeddingModel::BGESmallENV15Q)
                    .with_show_download_progress(true),
            )
            .context("init BGE-small-en-v1.5 via fastembed")?;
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
