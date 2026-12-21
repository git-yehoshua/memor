//! Persistent localhost MCP service (M5): Streamable HTTP on 127.0.0.1.
//!
//! The shared process keeps the embedding model and index warm so repeated
//! agent sessions don't pay per-call model-load latency. Security posture:
//!
//! - Binds loopback by default; non-loopback requires explicit opt-in PLUS token.
//! - Validates the Origin header (DNS-rebinding protection).
//! - Optional bearer token, mandatory for non-loopback binds.
//! - 1 MiB request body cap and bounded tool outputs.
//! - Never binds 0.0.0.0 unless explicitly requested with a token.

use crate::mcp::MemorService;
use anyhow::{Context, Result, anyhow, bail};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct ServeConfig {
    pub bind_ip: String,
    pub port: u16,
    pub token: Option<String>,
    pub allow_remote: bool,
    /// When true, the 8 direct note-mutating MCP tools are hidden and
    /// rejected server-side; memor_checkpoint (structured CAS note path +
    /// sync/verify) and derived-index processing stay available.
    pub read_only: bool,
}

/// Resolve and validate the bind address.
///
/// Loopback always allowed. Anything else requires BOTH `--allow-remote`
/// and `--token`: fail closed otherwise.
pub fn resolve_bind_addr(cfg: &ServeConfig) -> Result<SocketAddr> {
    let ip: IpAddr = cfg
        .bind_ip
        .parse()
        .map_err(|_| anyhow!("invalid bind IP: {}", cfg.bind_ip))?;
    if ip.is_loopback() {
        return Ok(SocketAddr::new(ip, cfg.port));
    }
    if cfg.allow_remote && cfg.token.as_deref().map(|t| !t.is_empty()).unwrap_or(false) {
        return Ok(SocketAddr::new(ip, cfg.port));
    }
    bail!(
        "refusing non-loopback bind {} without --allow-remote and --token; \
         the service must stay on localhost unless explicitly exposed with auth",
        ip
    );
}

/// Validate an Origin header value for DNS-rebinding protection.
///
/// Missing Origin is allowed (non-browser local tools like curl omit it;
/// browsers, the actual rebinding vector, always send it). A present Origin
/// must be loopback (`localhost`, `127.*`, `[::1]`).
pub fn origin_allowed(origin: Option<&str>) -> bool {
    let Some(value) = origin else {
        return true;
    };
    host_is_loopback(origin_host(value))
}

fn origin_host(origin: &str) -> &str {
    let after_scheme = origin.split("://").nth(1).unwrap_or(origin);
    let host_port = after_scheme.split('/').next().unwrap_or(after_scheme);
    // Strip port (careful with bracketed IPv6).
    if let Some(stripped) = host_port.strip_prefix('[') {
        return stripped.split(']').next().unwrap_or(stripped);
    }
    // Last ':' separates a port only if the tail is numeric; otherwise the
    // whole thing is the host (e.g. bare IPv6 without brackets).
    match host_port.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) => host,
        _ => host_port,
    }
}

fn host_is_loopback(host: &str) -> bool {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if h == "localhost" {
        return true;
    }
    // 127.0.0.0/8
    if let Ok(ip) = h.parse::<IpAddr>() {
        return ip.is_loopback();
    }
    // Bare "127.x" without full parse fallback (parse above covers it).
    false
}

/// Validate a request bearer token against the configured token.
/// No configured token = no auth required (loopback-only default).
pub fn token_valid(configured: Option<&str>, presented: Option<&str>) -> bool {
    let Some(expected) = configured.filter(|t| !t.is_empty()) else {
        return true;
    };
    let Some(got) = presented else {
        return false;
    };
    let got = got.strip_prefix("Bearer ").unwrap_or(got);
    // Constant-time-ish comparison without extra deps (length + all bytes).
    expected.len() == got.len()
        && expected
            .bytes()
            .zip(got.bytes())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

#[derive(Clone)]
struct AuthState {
    token: Option<String>,
}

/// Maximum accepted request body: 1 MiB. Tool payloads are small JSON;
/// large note writes go through the CLI, not the service.
const MAX_BODY_BYTES: u64 = 1024 * 1024;

async fn guard_middleware(
    axum::extract::State(state): axum::extract::State<Arc<AuthState>>,
    req: axum::http::Request<axum::body::Body>,
    next: axum::middleware::Next,
) -> Result<axum::response::Response, axum::http::StatusCode> {
    if let Some(len) = req
        .headers()
        .get(axum::http::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
    {
        if len > MAX_BODY_BYTES {
            return Err(axum::http::StatusCode::PAYLOAD_TOO_LARGE);
        }
    }
    if !origin_allowed(
        req.headers()
            .get(axum::http::header::ORIGIN)
            .and_then(|v| v.to_str().ok()),
    ) {
        tracing::warn!("rejected request with non-local Origin");
        return Err(axum::http::StatusCode::FORBIDDEN);
    }
    if !token_valid(
        state.token.as_deref(),
        req.headers()
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok()),
    ) {
        return Err(axum::http::StatusCode::UNAUTHORIZED);
    }
    Ok(next.run(req).await)
}

/// Local web UI (first slice: search + read + navigate, read-only).
/// Served from the same loopback `serve` process so there is no second
/// service to configure. The page is a single dependency-free HTML file;
/// all data flows through the JSON endpoints below, which reuse the same
/// `Store` calls as the CLI (no new query engine).
const UI_HTML: &str = include_str!("ui.html");

/// Canonical branding assets (`assets/branding/` is the single source of
/// truth; served compiled-in so the binary works from any cwd).
const BRAND_LOGO_SVG: &str = include_str!("../assets/branding/memor-logo.svg");
const BRAND_NAME_SVG: &str = include_str!("../assets/branding/memor-brand-name.svg");

#[derive(Clone)]
struct UiState {
    /// Vaults this server exposes (registry + session vault). Requests name a
    /// vault by id; the browser never supplies a path.
    vaults: std::sync::Arc<crate::vaults::VaultSet>,
    /// Layout cache keyed by (vault id, projected graph hash); recomputed
    /// only when that vault's structure or projection query changes.
    graph_cache: std::sync::Arc<
        std::sync::Mutex<std::collections::HashMap<(String, u64), crate::graph::Graph>>,
    >,
}

/// Resolve `?vault=<id>` (or the primary when omitted) to a usable vault.
fn resolve_vault(
    state: &UiState,
    id: Option<&str>,
) -> Result<(String, std::path::PathBuf), (axum::http::StatusCode, String)> {
    use axum::http::StatusCode;
    let entry = state
        .vaults
        .resolve(id)
        .ok_or((StatusCode::NOT_FOUND, "unknown vault".to_string()))?;
    if !crate::vaults::available(&entry.path) {
        return Err((
            StatusCode::CONFLICT,
            format!("vault unavailable: {}", entry.path.display()),
        ));
    }
    Ok((entry.id.clone(), entry.path.clone()))
}

async fn ui_index() -> axum::response::Html<&'static str> {
    axum::response::Html(UI_HTML)
}

async fn brand_logo() -> impl axum::response::IntoResponse {
    (
        [
            (
                axum::http::header::CONTENT_TYPE,
                "image/svg+xml; charset=utf-8",
            ),
            (axum::http::header::CACHE_CONTROL, "public, max-age=3600"),
        ],
        BRAND_LOGO_SVG,
    )
}

async fn brand_name() -> impl axum::response::IntoResponse {
    (
        [
            (
                axum::http::header::CONTENT_TYPE,
                "image/svg+xml; charset=utf-8",
            ),
            (axum::http::header::CACHE_CONTROL, "public, max-age=3600"),
        ],
        BRAND_NAME_SVG,
    )
}

#[derive(serde::Deserialize)]
struct StatusParams {
    /// Vault id from the registry (omit for the primary vault).
    #[serde(default)]
    vault: Option<String>,
}

#[derive(serde::Deserialize)]
struct SearchParams {
    /// Vault id from the registry (omit for the primary vault).
    #[serde(default)]
    vault: Option<String>,
    q: String,
    limit: Option<usize>,
    mode: Option<String>,
    per_note: Option<usize>,
}

#[derive(serde::Deserialize)]
struct ReadParams {
    /// Vault id from the registry (omit for the primary vault).
    #[serde(default)]
    vault: Option<String>,
    path: String,
}

#[derive(serde::Deserialize)]
struct ReadSectionParams {
    /// Vault id from the registry (omit for the primary vault).
    #[serde(default)]
    vault: Option<String>,
    path: String,
    heading: String,
}

#[derive(serde::Deserialize, Default)]
struct ListParams {
    /// Vault id from the registry (omit for the primary vault).
    #[serde(default)]
    vault: Option<String>,
    limit: Option<usize>,
    sort: Option<String>,
    deleted: Option<bool>,
}

#[derive(serde::Deserialize)]
struct BacklinksParams {
    /// Vault id from the registry (omit for the primary vault).
    #[serde(default)]
    vault: Option<String>,
    path: String,
}

#[derive(serde::Deserialize, Default)]
struct AuditParams {
    /// Vault id from the registry (omit for the primary vault).
    #[serde(default)]
    vault: Option<String>,
    limit: Option<usize>,
    op: Option<String>,
}

fn ui_err<E>(err: E) -> (axum::http::StatusCode, String)
where
    E: Into<anyhow::Error>,
{
    let err = err.into();
    let msg = format!("{err:#}");
    if msg.contains("invalid path") || msg.contains("not found") {
        return (axum::http::StatusCode::NOT_FOUND, msg);
    }
    (axum::http::StatusCode::INTERNAL_SERVER_ERROR, msg)
}

async fn api_status(
    axum::extract::State(state): axum::extract::State<UiState>,
    axum::extract::Query(p): axum::extract::Query<StatusParams>,
) -> Result<axum::Json<serde_json::Value>, (axum::http::StatusCode, String)> {
    let (_vault_id, root) = resolve_vault(&state, p.vault.as_deref())?;
    tokio::task::spawn_blocking(move || {
        let v = crate::vault::Vault::open_existing(&root).map_err(ui_err)?;
        let s = crate::store::Store::open_existing(&v).map_err(ui_err)?;
        s.status().map_err(ui_err)
    })
    .await
    .map_err(ui_err)?
    .map(|st| axum::Json(serde_json::to_value(&st).unwrap_or(serde_json::Value::Null)))
}

async fn api_orphans(
    axum::extract::State(state): axum::extract::State<UiState>,
    axum::extract::Query(p): axum::extract::Query<StatusParams>,
) -> Result<axum::Json<serde_json::Value>, (axum::http::StatusCode, String)> {
    let (_vault_id, root) = resolve_vault(&state, p.vault.as_deref())?;
    tokio::task::spawn_blocking(move || {
        let v = crate::vault::Vault::open_existing(&root).map_err(ui_err)?;
        let s = crate::store::Store::open_existing(&v).map_err(ui_err)?;
        s.orphan_report().map_err(ui_err)
    })
    .await
    .map_err(ui_err)?
    .map(|report| axum::Json(serde_json::to_value(&report).unwrap_or(serde_json::Value::Null)))
}

async fn api_search(
    axum::extract::State(state): axum::extract::State<UiState>,
    axum::extract::Query(p): axum::extract::Query<SearchParams>,
) -> Result<axum::Json<serde_json::Value>, (axum::http::StatusCode, String)> {
    if p.q.trim().is_empty() {
        return Err((axum::http::StatusCode::BAD_REQUEST, "missing ?q=".into()));
    }
    let (_vault_id, root) = resolve_vault(&state, p.vault.as_deref())?;
    tokio::task::spawn_blocking(move || {
        let v = crate::vault::Vault::open_existing(&root).map_err(ui_err)?;
        let s = crate::store::Store::open_existing(&v).map_err(ui_err)?;
        let freshness = s.freshness().map_err(ui_err)?;
        let limit = p.limit.unwrap_or(10).min(50);
        let per_note = p.per_note.unwrap_or(crate::retrieval::MAX_HITS_PER_NOTE);
        let mode = p.mode.unwrap_or_else(|| "hybrid".into());
        let hits = run_ui_search(&s, &p.q, limit, &mode, per_note).map_err(ui_err)?;
        Ok::<serde_json::Value, (axum::http::StatusCode, String)>(
            serde_json::to_value(crate::retrieval::SearchResponse { freshness, hits })
                .unwrap_or(serde_json::Value::Null),
        )
    })
    .await
    .map_err(ui_err)?
    .map(axum::Json)
}

#[cfg(feature = "embed")]
fn run_ui_search(
    s: &crate::store::Store,
    query: &str,
    limit: usize,
    mode: &str,
    per_note: usize,
) -> anyhow::Result<Vec<crate::retrieval::Hit>> {
    use crate::embed::EmbeddingProvider;
    if mode == "vector" {
        if s.vec_count().unwrap_or(0) == 0 {
            anyhow::bail!("no vectors indexed; run `memor embed` first");
        }
        let mut e = crate::embed::fastembed_provider::BgeSmallEmbedder::load()?;
        let qv = e.embed_query(query)?;
        let pool = crate::retrieval::candidate_pool(limit);
        return Ok(crate::retrieval::shape_results(
            s,
            s.vector_search_hits(&qv, pool)?,
            limit,
            per_note,
        ));
    }
    if mode == "fts" {
        return crate::retrieval::hybrid_search(s, query, None, limit, per_note);
    }
    if s.vec_count().unwrap_or(0) > 0 {
        match crate::embed::fastembed_provider::BgeSmallEmbedder::load() {
            Ok(mut e) => {
                return crate::retrieval::hybrid_search(s, query, Some(&mut e), limit, per_note);
            }
            Err(_) => return crate::retrieval::hybrid_search(s, query, None, limit, per_note),
        }
    }
    crate::retrieval::hybrid_search(s, query, None, limit, per_note)
}

#[cfg(not(feature = "embed"))]
fn run_ui_search(
    s: &crate::store::Store,
    query: &str,
    limit: usize,
    mode: &str,
    per_note: usize,
) -> anyhow::Result<Vec<crate::retrieval::Hit>> {
    if mode == "vector" {
        anyhow::bail!("vector mode needs --features embed; use fts or hybrid");
    }
    crate::retrieval::hybrid_search(s, query, None, limit, per_note)
}

async fn api_read(
    axum::extract::State(state): axum::extract::State<UiState>,
    axum::extract::Query(p): axum::extract::Query<ReadParams>,
) -> Result<axum::Json<serde_json::Value>, (axum::http::StatusCode, String)> {
    let (_vault_id, root) = resolve_vault(&state, p.vault.as_deref())?;
    tokio::task::spawn_blocking(move || {
        let v = crate::vault::Vault::open_existing(&root).map_err(ui_err)?;
        v.resolve(&p.path)
            .map_err(|e| ui_err(anyhow::anyhow!("invalid path {}: {e:#}", p.path)))?;
        let s = crate::store::Store::open_existing(&v).map_err(ui_err)?;
        let text = s
            .read_note_text(&p.path)
            .map_err(|e| ui_err(anyhow::anyhow!("not found {}: {e:#}", p.path)))?;
        Ok::<serde_json::Value, (axum::http::StatusCode, String)>(serde_json::json!({
            "path": p.path,
            "content": text,
        }))
    })
    .await
    .map_err(ui_err)?
    .map(axum::Json)
}

async fn api_read_section(
    axum::extract::State(state): axum::extract::State<UiState>,
    axum::extract::Query(p): axum::extract::Query<ReadSectionParams>,
) -> Result<axum::Json<serde_json::Value>, (axum::http::StatusCode, String)> {
    let (_vault_id, root) = resolve_vault(&state, p.vault.as_deref())?;
    tokio::task::spawn_blocking(move || {
        let v = crate::vault::Vault::open_existing(&root).map_err(ui_err)?;
        v.resolve(&p.path)
            .map_err(|e| ui_err(anyhow::anyhow!("invalid path {}: {e:#}", p.path)))?;
        let s = crate::store::Store::open_existing(&v).map_err(ui_err)?;
        match s.read_section(&p.path, &p.heading).map_err(ui_err)? {
            Some(text) => Ok::<serde_json::Value, (axum::http::StatusCode, String)>(
                serde_json::json!({ "path": p.path, "heading": p.heading, "content": text }),
            ),
            None => Err((
                axum::http::StatusCode::NOT_FOUND,
                "section not found".into(),
            )),
        }
    })
    .await
    .map_err(ui_err)?
    .map(axum::Json)
}

async fn api_list(
    axum::extract::State(state): axum::extract::State<UiState>,
    axum::extract::Query(p): axum::extract::Query<ListParams>,
) -> Result<axum::Json<serde_json::Value>, (axum::http::StatusCode, String)> {
    let (_vault_id, root) = resolve_vault(&state, p.vault.as_deref())?;
    tokio::task::spawn_blocking(move || {
        let v = crate::vault::Vault::open_existing(&root).map_err(ui_err)?;
        let s = crate::store::Store::open_existing(&v).map_err(ui_err)?;
        let limit = p.limit.unwrap_or(100).min(1000);
        let out = if p.deleted.unwrap_or(false) {
            serde_json::to_value(&s.list_deleted(limit).map_err(ui_err)?).map_err(ui_err)?
        } else {
            let sort = crate::store::NotesSort::parse(p.sort.as_deref()).map_err(ui_err)?;
            serde_json::to_value(&s.list_notes_sorted(limit, sort).map_err(ui_err)?)
                .map_err(ui_err)?
        };
        Ok::<serde_json::Value, (axum::http::StatusCode, String)>(out)
    })
    .await
    .map_err(ui_err)?
    .map(axum::Json)
}

async fn api_backlinks(
    axum::extract::State(state): axum::extract::State<UiState>,
    axum::extract::Query(p): axum::extract::Query<BacklinksParams>,
) -> Result<axum::Json<serde_json::Value>, (axum::http::StatusCode, String)> {
    let (_vault_id, root) = resolve_vault(&state, p.vault.as_deref())?;
    tokio::task::spawn_blocking(move || {
        let v = crate::vault::Vault::open_existing(&root).map_err(ui_err)?;
        let s = crate::store::Store::open_existing(&v).map_err(ui_err)?;
        let bl = s.backlinks(&p.path).map_err(ui_err)?;
        serde_json::to_value(&bl).map_err(ui_err)
    })
    .await
    .map_err(ui_err)?
    .map(axum::Json)
}

async fn api_audit(
    axum::extract::State(state): axum::extract::State<UiState>,
    axum::extract::Query(p): axum::extract::Query<AuditParams>,
) -> Result<axum::Json<serde_json::Value>, (axum::http::StatusCode, String)> {
    let (_vault_id, root) = resolve_vault(&state, p.vault.as_deref())?;
    tokio::task::spawn_blocking(move || {
        let v = crate::vault::Vault::open_existing(&root).map_err(ui_err)?;
        let s = crate::store::Store::open_existing(&v).map_err(ui_err)?;
        let entries = s
            .audit_log(p.limit.unwrap_or(100).min(1000), p.op.as_deref())
            .map_err(ui_err)?;
        serde_json::to_value(&entries).map_err(ui_err)
    })
    .await
    .map_err(ui_err)?
    .map(axum::Json)
}

async fn api_graph(
    axum::extract::State(state): axum::extract::State<UiState>,
    headers: axum::http::HeaderMap,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Result<axum::response::Response, (axum::http::StatusCode, String)> {
    use axum::response::IntoResponse;
    let if_none_match = headers
        .get(axum::http::header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.trim().trim_matches('"').to_ascii_lowercase());
    let vault_id = params.get("vault").cloned();
    let (vid, root) = resolve_vault(&state, vault_id.as_deref())?;
    let cache = state.graph_cache;
    let dim = |k: &str, default: f64, lo: f64, hi: f64| {
        params
            .get(k)
            .and_then(|v| v.parse::<f64>().ok())
            .map_or(default, |v| v.clamp(lo, hi))
    };
    let (graph_w, graph_h) = (
        dim("w", 1000.0, 600.0, 2000.0),
        dim("h", 700.0, 400.0, 1600.0),
    );
    let query = {
        let layers = params.get("layers").map(|v| {
            v.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        });
        let flag = |k: &str, default: bool| {
            params.get(k).map_or(default, |v| {
                !matches!(
                    v.to_ascii_lowercase().as_str(),
                    "0" | "false" | "off" | "no"
                )
            })
        };
        let dir = match params.get("dir").map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("in") => crate::graph::LocalDir::In,
            Some("out") => crate::graph::LocalDir::Out,
            _ => crate::graph::LocalDir::Both,
        };
        let depth = params
            .get("depth")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(1)
            .min(5);
        let grace_minutes = params
            .get("grace")
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(10)
            .min(120);
        crate::graph::ProjectionQuery {
            layers,
            include_ghosts: flag("ghosts", true),
            include_orphans: flag("orphans", true),
            q: params.get("q").cloned(),
            local: params.get("local").cloned(),
            depth,
            dir,
            grace_minutes,
        }
    };
    let (hash, body) = tokio::task::spawn_blocking(move || {
        let v = crate::vault::Vault::open_existing(&root).map_err(ui_err)?;
        let s = crate::store::Store::open_existing(&v).map_err(ui_err)?;
        let notes = s
            .list_notes_sorted(100_000, crate::store::NotesSort::Path)
            .map_err(ui_err)?;
        let records: Vec<crate::store::EdgeRecord> = s
            .graph_edges()
            .map_err(ui_err)?
            .into_iter()
            .filter(|e| e.status != "rejected")
            .collect();
        use std::collections::{HashMap, HashSet};
        let communities = s.note_communities().map_err(ui_err)?;
        let mut specs: Vec<crate::graph::NodeSpec> = notes
            .iter()
            .map(|n| {
                let (community, community_label) = communities
                    .get(&n.id.to_string())
                    .map(|(c, l)| (Some(c.clone()), Some(l.clone())))
                    .unwrap_or((None, None));
                crate::graph::NodeSpec {
                    id: n.id.to_string(),
                    path: n.path.clone(),
                    title: n.title.clone(),
                    stale: n.is_stale,
                    ghost: false,
                    tags: n.tags.clone(),
                    updated_at: Some(n.updated_at),
                    grace: false,
                    community,
                    community_label,
                }
            })
            .collect();
        let live_paths: HashSet<&str> = notes.iter().map(|n| n.path.as_str()).collect();
        let mut ghosts: HashMap<String, String> = HashMap::new();
        for e in &records {
            if !live_paths.contains(e.src_path.as_str()) {
                ghosts
                    .entry(e.src_note.clone())
                    .or_insert_with(|| e.src_path.clone());
            }
            if !live_paths.contains(e.dst_path.as_str()) {
                ghosts
                    .entry(e.dst_note.clone())
                    .or_insert_with(|| e.dst_path.clone());
            }
        }
        for (id, path) in ghosts {
            let name = path.rsplit('/').next().unwrap_or(path.as_str());
            let title = name.strip_suffix(".md").unwrap_or(name).to_string();
            specs.push(crate::graph::NodeSpec {
                id,
                path,
                title,
                stale: false,
                ghost: true,
                tags: vec![],
                updated_at: None,
                grace: false,
                community: None,
                community_label: None,
            });
        }
        let edges: Vec<crate::graph::EdgeSpec> = records
            .iter()
            .map(|e| crate::graph::EdgeSpec {
                source: e.src_note.clone(),
                target: e.dst_note.clone(),
                layer: e.layer.clone(),
                kind: e.kind.clone(),
                weight: e.weight,
                confidence: e.confidence,
                method: e.method.clone(),
            })
            .collect();
        let (specs, edges) = crate::graph::project(&specs, &edges, &query);
        let hash = crate::graph::layered_hash(&specs, &edges)
            ^ (((graph_w as u64) << 32) | (graph_h as u64)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        // Unchanged projection: answer 304 before touching the layout cache.
        if if_none_match.as_deref() == Some(format!("{hash:x}").as_str()) {
            return Ok::<_, (axum::http::StatusCode, String)>((hash, None));
        }
        if let Ok(guard) = cache.lock() {
            if let Some(graph) = guard.get(&(vid.clone(), hash)) {
                return serde_json::to_value(graph)
                    .map(|v| (hash, Some(v)))
                    .map_err(ui_err);
            }
        }
        let graph = crate::graph::build_layered_sized(&specs, &edges, graph_w, graph_h);
        if let Ok(mut guard) = cache.lock() {
            if guard.len() >= 8 {
                guard.clear();
            }
            guard.insert((vid.clone(), hash), graph.clone());
        }
        serde_json::to_value(&graph)
            .map(|v| (hash, Some(v)))
            .map_err(ui_err)
    })
    .await
    .map_err(ui_err)??;

    let etag = format!("\"{:x}\"", hash);
    let mut out_headers = axum::http::HeaderMap::new();
    out_headers.insert(
        axum::http::header::ETAG,
        axum::http::HeaderValue::from_str(&etag)
            .map_err(|e| (axum::http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?,
    );
    out_headers.insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-cache"),
    );
    match body {
        None => Ok((axum::http::StatusCode::NOT_MODIFIED, out_headers).into_response()),
        Some(v) => Ok((out_headers, axum::Json(v)).into_response()),
    }
}

/// Vaults this server exposes, with cheap counts. Unavailable entries are
/// kept (the switcher shows them disabled with the reason) rather than hidden.
async fn api_vaults(
    axum::extract::State(state): axum::extract::State<UiState>,
) -> Result<axum::Json<serde_json::Value>, (axum::http::StatusCode, String)> {
    let entries = state.vaults.entries.clone();
    let primary = state.vaults.primary.clone();
    tokio::task::spawn_blocking(move || {
        let mut out = Vec::new();
        for e in entries {
            let path = e.path.display().to_string();
            let row = match crate::vault::Vault::open_existing(&e.path) {
                Err(err) => serde_json::json!({
                    "id": e.id, "name": e.name, "path": path,
                    "available": false, "error": format!("{err:#}"),
                }),
                Ok(v) => match crate::store::Store::open_existing(&v) {
                    Err(err) => serde_json::json!({
                        "id": e.id, "name": e.name, "path": path,
                        "available": false, "error": format!("{err:#}"),
                    }),
                    Ok(s) => match s.quick_counts() {
                        Err(err) => serde_json::json!({
                            "id": e.id, "name": e.name, "path": path,
                            "available": false, "error": format!("{err:#}"),
                        }),
                        Ok((notes, chunks)) => serde_json::json!({
                            "id": e.id, "name": e.name, "path": path,
                            "notes": notes,
                            "chunks": chunks,
                            "available": true,
                        }),
                    },
                },
            };
            out.push(row);
        }
        Ok::<_, (axum::http::StatusCode, String)>(serde_json::json!({
            "primary": primary,
            "vaults": out,
        }))
    })
    .await
    .map_err(ui_err)?
    .map(axum::Json)
}

/// Server-sent events: pushes a `graph` event whenever the store's
/// `graph_version` changes (any process may be the writer). The UI uses this
/// instead of polling; the payload is only the version, the client refetches
/// `/api/graph` with an ETag, so unchanged projections cost a 304.
async fn api_events(
    axum::extract::State(state): axum::extract::State<UiState>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Result<impl axum::response::IntoResponse, (axum::http::StatusCode, String)> {
    use tokio_stream::{StreamExt, wrappers::ReceiverStream};
    let vault_id = params.get("vault").cloned();
    let (_vid, root) = resolve_vault(&state, vault_id.as_deref())?;
    // Small channel: the loop only needs one pending event; a full channel
    // means a slow client and the send will simply be retried next tick.
    let (tx, rx) = tokio::sync::mpsc::channel::<u64>(4);
    tokio::spawn(async move {
        let mut last: Option<u64> = None;
        loop {
            let r = root.clone();
            let v = tokio::task::spawn_blocking(move || -> Option<u64> {
                let vault = crate::vault::Vault::open_existing(&r).ok()?;
                let store = crate::store::Store::open_existing(&vault).ok()?;
                store.graph_version().ok()
            })
            .await
            .ok()
            .flatten()
            .unwrap_or(0);
            if last.is_none() {
                // Establish the baseline without pushing an initial event:
                // the UI loads its graph on boot, so an initial push only
                // caused a duplicate /api/graph request.
                last = Some(v);
            } else if last != Some(v) {
                last = Some(v);
                if tx.send(v).await.is_err() {
                    break; // client disconnected
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
        }
    });
    let stream = ReceiverStream::new(rx).map(|v| {
        Ok::<_, std::convert::Infallible>(
            axum::response::sse::Event::default()
                .event("graph")
                .id(v.to_string())
                .data(format!("{{\"version\":{v}}}")),
        )
    });
    let boxed: std::pin::Pin<
        Box<
            dyn tokio_stream::Stream<
                    Item = Result<axum::response::sse::Event, std::convert::Infallible>,
                > + Send,
        >,
    > = Box::pin(stream);
    Ok(axum::response::sse::Sse::new(boxed).keep_alive(axum::response::sse::KeepAlive::default()))
}

/// True when a process command line runs the `serve` subcommand.
///
/// Token-based, not substring: the value of a value-taking flag
/// (`--vault`, `--registry`, `--bind`, `--port`, `--token`) is skipped, so
/// e.g. `memor --vault serve mcp` (a vault literally named "serve") does
/// not match, and neither do `memor watch` / `memor mcp` processes.
pub fn is_serve_command_line(cmd: &str) -> bool {
    // First token is the executable path (possibly quoted, possibly split
    // by whitespace when it contains spaces — harmless: a split remainder
    // like `Files\memor.exe"` is never the bare token `serve`).
    let mut tokens = cmd.split_whitespace();
    if tokens.next().is_none() {
        return false;
    }
    let mut skip_value = false;
    for tok in tokens {
        let t = tok.trim_matches('"');
        if skip_value {
            skip_value = false;
            continue;
        }
        match t {
            "--vault" | "--registry" | "--bind" | "--port" | "--token" => {
                skip_value = true;
            }
            "serve" => return true,
            _ => {}
        }
    }
    false
}

/// Parse `"<pid> <command line>"` / `"<pid>\t<command line>"` listing lines
/// into `(pid, command_line)` pairs for serve processes only, excluding
/// `own_pid` (the `memor serve --end` invocation matches itself otherwise).
pub fn parse_serve_targets(listing: &str, own_pid: u32) -> Vec<(u32, String)> {
    listing
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let split = line.find(|c: char| c.is_whitespace())?;
            let pid: u32 = line[..split].parse().ok()?;
            let cmd = line[split..].trim();
            if pid == own_pid || !is_serve_command_line(cmd) {
                return None;
            }
            Some((pid, cmd.to_string()))
        })
        .collect()
}

/// List `memor` processes as `"<pid>\t<command line>"` lines.
#[cfg(windows)]
fn list_memor_processes() -> Result<String> {
    let out = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Get-CimInstance Win32_Process -Filter \"Name='memor.exe'\" | \
             ForEach-Object { \"$($_.ProcessId)`t$($_.CommandLine)\" }",
        ])
        .output()
        .context("failed to enumerate memor processes via PowerShell")?;
    anyhow::ensure!(
        out.status.success(),
        "process enumeration failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// List `memor` processes as `"<pid> <command line>"` lines.
#[cfg(not(windows))]
fn list_memor_processes() -> Result<String> {
    let out = std::process::Command::new("ps")
        .args(["-eo", "pid=,args="])
        .output()
        .context("failed to enumerate processes via ps")?;
    anyhow::ensure!(
        out.status.success(),
        "process enumeration failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| {
            // basename of argv[0] is memor (allow an .exe suffix)
            l.trim().split_whitespace().next().is_some_and(|argv0| {
                let base = argv0.rsplit('/').next().unwrap_or(argv0);
                base == "memor" || base == "memor.exe"
            })
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

#[cfg(windows)]
fn kill_process(pid: u32) {
    // TerminateProcess: a console process started hidden has no window for
    // a graceful close, and Ctrl-C cannot be sent cross-process.
    let _ = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F"])
        .output();
}

#[cfg(not(windows))]
fn kill_process(pid: u32) {
    // SIGTERM default action terminates; in-flight SQLite work is WAL-safe.
    let _ = std::process::Command::new("kill")
        .arg(pid.to_string())
        .output();
}

/// Stop every running `memor serve` process (any port/vault), returning the
/// PIDs confirmed gone. Empty when nothing was running (idempotent success).
/// Never touches `memor mcp` / `memor watch` / one-shot commands.
pub fn stop_all_serve_processes() -> Result<Vec<u32>> {
    let own_pid = std::process::id();
    let targets = parse_serve_targets(&list_memor_processes()?, own_pid);
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let pids: Vec<u32> = targets.iter().map(|(pid, _)| *pid).collect();
    for pid in &pids {
        kill_process(*pid);
    }
    // Wait briefly for exits to become visible before reporting.
    let mut remaining = pids.clone();
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        if let Ok(listing) = list_memor_processes() {
            let alive: std::collections::HashSet<u32> = parse_serve_targets(&listing, own_pid)
                .into_iter()
                .map(|(pid, _)| pid)
                .collect();
            remaining.retain(|pid| alive.contains(pid));
        }
        if remaining.is_empty() {
            break;
        }
    }
    anyhow::ensure!(
        remaining.is_empty(),
        "could not stop memor serve process(es): {remaining:?}"
    );
    Ok(pids)
}

/// Run the persistent MCP service until Ctrl-C.
pub async fn serve_http(
    root: std::path::PathBuf,
    cfg: &ServeConfig,
    vaults: crate::vaults::VaultSet,
) -> Result<()> {
    let addr = resolve_bind_addr(cfg)?;
    // Fail fast on a missing/uninitialized vault: before binding or
    // warming the embedding model.
    let gate = crate::vault::Vault::open_existing(&root)?;
    let _initialized = crate::store::Store::open_existing(&gate)?;
    let read_only = cfg.read_only;
    let template = {
        #[cfg(feature = "embed")]
        {
            match MemorService::with_warm_embedder(root.clone()) {
                Ok(s) => {
                    tracing::info!("embedder warmed for persistent service");
                    s.with_read_only(read_only)
                }
                Err(err) => {
                    tracing::warn!("warm embedder unavailable, FTS-only service: {err:#}");
                    MemorService::new(root.clone()).with_read_only(read_only)
                }
            }
        }
        #[cfg(not(feature = "embed"))]
        {
            MemorService::new(root.clone()).with_read_only(read_only)
        }
    };

    let service = rmcp::transport::streamable_http_server::StreamableHttpService::new(
        move || Ok(template.clone()),
        Arc::new(
            rmcp::transport::streamable_http_server::session::local::LocalSessionManager::default(),
        ),
        rmcp::transport::streamable_http_server::StreamableHttpServerConfig::default(),
    );

    let auth = Arc::new(AuthState {
        token: cfg.token.clone(),
    });
    let ui = UiState {
        vaults: Arc::new(vaults.clone()),
        graph_cache: Default::default(),
    };
    let app = axum::Router::new()
        .route("/", axum::routing::get(ui_index))
        .route("/brand/memor-logo.svg", axum::routing::get(brand_logo))
        .route(
            "/brand/memor-brand-name.svg",
            axum::routing::get(brand_name),
        )
        .route("/api/status", axum::routing::get(api_status))
        .route("/api/orphans", axum::routing::get(api_orphans))
        .route("/api/search", axum::routing::get(api_search))
        .route("/api/read", axum::routing::get(api_read))
        .route("/api/read-section", axum::routing::get(api_read_section))
        .route("/api/list", axum::routing::get(api_list))
        .route("/api/backlinks", axum::routing::get(api_backlinks))
        .route("/api/audit", axum::routing::get(api_audit))
        .route("/api/vaults", axum::routing::get(api_vaults))
        .route("/api/graph", axum::routing::get(api_graph))
        .route("/api/events", axum::routing::get(api_events))
        .route_service("/mcp", service)
        .with_state(ui)
        .layer(axum::middleware::from_fn_with_state(auth, guard_middleware));

    tracing::info!("serving MCP at http://{addr}/mcp + UI at http://{addr}/ (Ctrl-C to stop)");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    // Always visible: tracing::info below is hidden unless RUST_LOG is set,
    // which leaves the terminal blank and the server looking dead.
    eprintln!("memor serving: UI at http://{addr}/  MCP at http://{addr}/mcp  (Ctrl-C to stop)");
    for e in &vaults.entries {
        let mark = if e.id == vaults.primary { "*" } else { " " };
        eprintln!("  {mark} {}  {}  {}", e.id, e.name, e.path.display());
    }
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(bind_ip: &str, allow_remote: bool, token: Option<&str>) -> ServeConfig {
        ServeConfig {
            bind_ip: bind_ip.into(),
            port: 8931,
            token: token.map(|s| s.into()),
            allow_remote,
            read_only: false,
        }
    }

    #[test]
    fn loopback_binds_always_allowed() {
        assert!(resolve_bind_addr(&cfg("127.0.0.1", false, None)).is_ok());
        assert!(resolve_bind_addr(&cfg("::1", false, None)).is_ok());
        assert!(resolve_bind_addr(&cfg("localhost", false, None)).is_err()); // not an IP literal
    }

    #[test]
    fn non_loopback_needs_opt_in_plus_token() {
        assert!(resolve_bind_addr(&cfg("0.0.0.0", false, None)).is_err());
        assert!(resolve_bind_addr(&cfg("0.0.0.0", true, None)).is_err());
        assert!(resolve_bind_addr(&cfg("0.0.0.0", false, Some("s3cret"))).is_err());
        assert!(resolve_bind_addr(&cfg("0.0.0.0", true, Some("s3cret"))).is_ok());
        assert!(resolve_bind_addr(&cfg("192.168.1.10", true, Some("s3cret"))).is_ok());
        assert!(resolve_bind_addr(&cfg("not-an-ip", false, None)).is_err());
    }

    #[test]
    fn origin_policy() {
        assert!(origin_allowed(None));
        assert!(origin_allowed(Some("http://localhost:8931")));
        assert!(origin_allowed(Some("http://127.0.0.1")));
        assert!(origin_allowed(Some("http://127.0.0.1:3000")));
        assert!(origin_allowed(Some("http://[::1]:8931")));
        assert!(!origin_allowed(Some("http://evil.example")));
        assert!(!origin_allowed(Some("https://192.168.1.10")));
        assert!(!origin_allowed(Some("http://example.com")));
        assert!(!origin_allowed(Some("null")));
    }

    #[test]
    fn token_policy() {
        assert!(token_valid(None, None));
        assert!(token_valid(None, Some("Bearer x")));
        assert!(!token_valid(Some("s3cret"), None));
        assert!(!token_valid(Some("s3cret"), Some("Bearer wrong")));
        assert!(token_valid(Some("s3cret"), Some("Bearer s3cret")));
        assert!(!token_valid(Some("s3cret"), Some("Bearer s3cre")));
    }

    #[test]
    fn serve_command_line_matching() {
        assert!(is_serve_command_line(
            r"C:\Users\Admin\.cargo\bin\memor.exe serve"
        ));
        assert!(is_serve_command_line("memor serve --port 8932 --read-only"));
        assert!(is_serve_command_line("memor --vault C:\\Notes serve"));
        assert!(is_serve_command_line("memor serve --end"));
        // Never mcp/watch/one-shot, even when serve appears inside a path.
        assert!(!is_serve_command_line("memor mcp --read-only"));
        assert!(!is_serve_command_line("memor watch"));
        assert!(!is_serve_command_line("memor status"));
        assert!(!is_serve_command_line(r"memor --vault C:\serve\notes mcp"));
        // A vault literally named "serve" is a flag value, not the subcommand.
        assert!(!is_serve_command_line("memor --vault serve mcp"));
        assert!(!is_serve_command_line("memor --vault=serve mcp"));
    }

    #[test]
    fn parse_serve_targets_excludes_self_and_non_serve() {
        let listing = "71252\t\"C:\\\\memor.exe\" serve\n\
                       999\tmemor mcp --read-only\n\
                       1000\tmemor serve --end\n\
                       1001\tmemor watch\n";
        let targets = parse_serve_targets(listing, 1000);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].0, 71252);
    }
}
