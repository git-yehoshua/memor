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
use anyhow::{Result, anyhow, bail};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct ServeConfig {
    pub bind_ip: String,
    pub port: u16,
    pub token: Option<String>,
    pub allow_remote: bool,
    /// When true, the 8 mutating MCP tools are hidden and rejected server-side.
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

#[derive(Clone)]
struct UiState {
    root: std::path::PathBuf,
    /// Layout cache keyed by the projected graph hash; recomputed only when
    /// the note set, link structure, or projection query changes.
    /// Deterministic, so a cold cache reproduces the same positions.
    graph_cache:
        std::sync::Arc<std::sync::Mutex<std::collections::HashMap<u64, crate::graph::Graph>>>,
}

async fn ui_index() -> axum::response::Html<&'static str> {
    axum::response::Html(UI_HTML)
}

#[derive(serde::Deserialize)]
struct SearchParams {
    q: String,
    limit: Option<usize>,
    mode: Option<String>,
    per_note: Option<usize>,
}

#[derive(serde::Deserialize)]
struct ReadParams {
    path: String,
}

#[derive(serde::Deserialize)]
struct ReadSectionParams {
    path: String,
    heading: String,
}

#[derive(serde::Deserialize, Default)]
struct ListParams {
    limit: Option<usize>,
    sort: Option<String>,
    deleted: Option<bool>,
}

#[derive(serde::Deserialize)]
struct BacklinksParams {
    path: String,
}

#[derive(serde::Deserialize, Default)]
struct AuditParams {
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
) -> Result<axum::Json<serde_json::Value>, (axum::http::StatusCode, String)> {
    let root = state.root;
    tokio::task::spawn_blocking(move || {
        let v = crate::vault::Vault::open_existing(&root).map_err(ui_err)?;
        let s = crate::store::Store::open_existing(&v).map_err(ui_err)?;
        s.status().map_err(ui_err)
    })
    .await
    .map_err(ui_err)?
    .map(|st| axum::Json(serde_json::to_value(&st).unwrap_or(serde_json::Value::Null)))
}

async fn api_search(
    axum::extract::State(state): axum::extract::State<UiState>,
    axum::extract::Query(p): axum::extract::Query<SearchParams>,
) -> Result<axum::Json<serde_json::Value>, (axum::http::StatusCode, String)> {
    if p.q.trim().is_empty() {
        return Err((axum::http::StatusCode::BAD_REQUEST, "missing ?q=".into()));
    }
    let root = state.root;
    tokio::task::spawn_blocking(move || {
        let v = crate::vault::Vault::open_existing(&root).map_err(ui_err)?;
        let s = crate::store::Store::open_existing(&v).map_err(ui_err)?;
        let limit = p.limit.unwrap_or(10).min(50);
        let per_note = p.per_note.unwrap_or(crate::retrieval::MAX_HITS_PER_NOTE);
        let mode = p.mode.unwrap_or_else(|| "hybrid".into());
        run_ui_search(&s, &p.q, limit, &mode, per_note).map_err(ui_err)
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
) -> anyhow::Result<serde_json::Value> {
    use crate::embed::EmbeddingProvider;
    let hits = if mode == "vector" {
        if s.vec_count().unwrap_or(0) == 0 {
            anyhow::bail!("no vectors indexed; run `memor embed` first");
        }
        let mut e = crate::embed::fastembed_provider::BgeSmallEmbedder::load()?;
        let qv = e.embed_query(query)?;
        let pool = crate::retrieval::candidate_pool(limit);
        crate::retrieval::shape_results(s, s.vector_search_hits(&qv, pool)?, limit, per_note)
    } else if mode == "fts" {
        crate::retrieval::hybrid_search(s, query, None, limit, per_note)?
    } else if s.vec_count().unwrap_or(0) > 0 {
        match crate::embed::fastembed_provider::BgeSmallEmbedder::load() {
            Ok(mut e) => crate::retrieval::hybrid_search(s, query, Some(&mut e), limit, per_note)?,
            Err(_) => crate::retrieval::hybrid_search(s, query, None, limit, per_note)?,
        }
    } else {
        crate::retrieval::hybrid_search(s, query, None, limit, per_note)?
    };
    Ok(serde_json::to_value(&hits)?)
}

#[cfg(not(feature = "embed"))]
fn run_ui_search(
    s: &crate::store::Store,
    query: &str,
    limit: usize,
    mode: &str,
    per_note: usize,
) -> anyhow::Result<serde_json::Value> {
    if mode == "vector" {
        anyhow::bail!("vector mode needs --features embed; use fts or hybrid");
    }
    let hits = crate::retrieval::hybrid_search(s, query, None, limit, per_note)?;
    Ok(serde_json::to_value(&hits)?)
}

async fn api_read(
    axum::extract::State(state): axum::extract::State<UiState>,
    axum::extract::Query(p): axum::extract::Query<ReadParams>,
) -> Result<axum::Json<serde_json::Value>, (axum::http::StatusCode, String)> {
    let root = state.root;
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
    let root = state.root;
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
    let root = state.root;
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
    let root = state.root;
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
    let root = state.root;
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
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Result<axum::Json<serde_json::Value>, (axum::http::StatusCode, String)> {
    let root = state.root;
    let cache = state.graph_cache;
    let dim = |k: &str, default: f64, lo: f64, hi: f64| {
        params
            .get(k)
            .and_then(|v| v.parse::<f64>().ok())
            .map_or(default, |v| v.clamp(lo, hi))
    };
    let (graph_w, graph_h) = (dim("w", 1000.0, 600.0, 2000.0), dim("h", 700.0, 400.0, 1600.0));
    let query = {
        let layers = params.get("layers").map(|v| {
            v.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        });
        let flag = |k: &str, default: bool| {
            params.get(k).map_or(default, |v| {
                !matches!(v.to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no")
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
        crate::graph::ProjectionQuery {
            layers,
            include_ghosts: flag("ghosts", true),
            include_orphans: flag("orphans", true),
            q: params.get("q").cloned(),
            local: params.get("local").cloned(),
            depth,
            dir,
        }
    };
    tokio::task::spawn_blocking(move || {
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
        if let Ok(guard) = cache.lock() {
            if let Some(graph) = guard.get(&hash) {
                return serde_json::to_value(graph).map_err(ui_err);
            }
        }
        let graph = crate::graph::build_layered_sized(&specs, &edges, graph_w, graph_h);
        if let Ok(mut guard) = cache.lock() {
            if guard.len() >= 8 {
                guard.clear();
            }
            guard.insert(hash, graph.clone());
        }
        serde_json::to_value(&graph).map_err(ui_err)
    })
    .await
    .map_err(ui_err)?
    .map(axum::Json)
}

/// Run the persistent MCP service until Ctrl-C.
pub async fn serve_http(root: std::path::PathBuf, cfg: &ServeConfig) -> Result<()> {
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
        root: root.clone(),
        graph_cache: Default::default(),
    };
    let app = axum::Router::new()
        .route("/", axum::routing::get(ui_index))
        .route("/api/status", axum::routing::get(api_status))
        .route("/api/search", axum::routing::get(api_search))
        .route("/api/read", axum::routing::get(api_read))
        .route("/api/read-section", axum::routing::get(api_read_section))
        .route("/api/list", axum::routing::get(api_list))
        .route("/api/backlinks", axum::routing::get(api_backlinks))
        .route("/api/audit", axum::routing::get(api_audit))
        .route("/api/graph", axum::routing::get(api_graph))
        .route_service("/mcp", service)
        .with_state(ui)
        .layer(axum::middleware::from_fn_with_state(auth, guard_middleware));

    tracing::info!("serving MCP at http://{addr}/mcp + UI at http://{addr}/ (Ctrl-C to stop)");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    // Always visible: tracing::info below is hidden unless RUST_LOG is set,
    // which leaves the terminal blank and the server looking dead.
    eprintln!("memor serving: UI at http://{addr}/  MCP at http://{addr}/mcp  (Ctrl-C to stop)");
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
}
