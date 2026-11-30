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
    /// When true, the 5 mutating MCP tools are hidden and rejected server-side.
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
    let app = axum::Router::new()
        .route_service("/mcp", service)
        .layer(axum::middleware::from_fn_with_state(auth, guard_middleware));

    tracing::info!("serving MCP at http://{addr}/mcp (Ctrl-C to stop)");
    let listener = tokio::net::TcpListener::bind(addr).await?;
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
